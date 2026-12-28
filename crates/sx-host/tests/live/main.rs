//! Live chains with the test plug-in in real processes: what is heard while the
//! plug-ins run, crash, hang, change and are switched off.
//!
//! The sound comes at the speed it has in the mixer, and a busy computer may
//! miss a quantum. So the tests do not count on the clock: every quantum that
//! was heard has to be one of the few things it may be ([`Heard`]), the count of
//! those without the plug-ins has to be the one the chain reports, and a test
//! goes on until it has seen what it is about.

#![allow(clippy::expect_used, clippy::panic)]

#[cfg(target_os = "linux")]
mod racks;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, violation_count};
use astack_core::Insert;
use sx_host::{
    Event, Failure, Home, HostError, Keeper, Knob, LiveChain, Plugin, Room, SavedState, Setting,
    Status, SteadyChain,
};
use sx_testplug::{CRASH, HANG, LEARNED, LONGER, RESTLESS, SPOIL, Settings, stall};

/// Counts memory taken or given back inside `assert_no_alloc`.
#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

/// Runs what the sound thread runs, which takes no memory and gives none back.
fn assert_no_alloc(run: impl FnOnce()) {
    assert_no_alloc::assert_no_alloc(run);
    assert_eq!(violation_count(), 0);
}

const RATE: u32 = 96_000;
const QUANTUM: usize = sx_host::QUANTUM;
/// What a chain adds to the plug-ins' delay: 42.7 ms.
const ADDED: usize = 4 * QUANTUM;
/// The mixer's block.
const BLOCK: usize = 128;
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Runs each of these tests with the plug-ins in a process of this program's
/// (`here`) and in a rack (`in_a_rack`).
macro_rules! in_both_homes {
    ($($(#[$meta:meta])* $test:ident,)*) => {
        $($(#[$meta])* mod $test {
            #[test]
            fn here() {
                super::$test(&sx_host::Home::Here);
            }

            #[test]
            fn in_a_rack() {
                super::$test(&super::rack());
            }
        })*
    };
}

in_both_homes! {
    a_live_chain_and_a_steady_one_give_the_same_samples_at_the_delay_they_tell,
    sound_that_comes_in_a_burst_is_not_missed,
    the_dry_sound_forgets_too,
    a_crash_leaves_the_dry_sound_until_the_plug_in_is_back,
    a_hang_leaves_the_dry_sound_until_the_plug_in_is_back,
    a_sample_that_is_no_number_is_never_heard,
    a_stall_too_long_is_covered_and_the_plug_in_plays_on,
    the_settings_saved_last_come_back,
    a_plug_in_that_plays_says_its_settings_and_is_turned,
    a_new_delay_is_told_when_it_is_heard,
    a_plug_in_that_keeps_announcing_its_delay_is_heard_all_the_same,
    switched_off_and_on_the_sound_stays_in_its_place,
    after_three_failures_the_next_start_waits,
    a_process_that_does_not_start_is_tried_again,
    a_delay_too_long_to_make_up_for_is_refused,
    a_delay_that_becomes_too_long_ends_with_the_settings_saved_last,
    a_chain_that_is_too_slow_again_and_again_is_left_out_for_a_while,
    without_its_keeper_the_chain_goes_on_dry,
    a_plug_in_without_a_window_says_so_and_plays_on,
    #[cfg(windows)]
    a_plug_in_and_its_window_know_nothing_of_a_scaled_screen,
    #[cfg(windows)]
    the_process_runs_where_it_is_told_after_a_crash_too,
}

/// A rack on this system. What it cannot say through its engine it writes to
/// the standard error.
fn rack() -> Home {
    Home::Rack(match wine() {
        Some([wine, windows]) => vec![wine.into(), windows.join("sx-rack.exe").into()],
        None => vec![env!("CARGO_BIN_EXE_sx-rack").into()],
    })
}

/// A chain alone, that runs anywhere.
fn setting(home: &Home) -> Setting {
    Setting {
        rate: RATE,
        quantum: QUANTUM,
        turn: (0, 1),
        room: Room::default(),
        variables: Vec::new(),
        home: home.clone(),
    }
}

/// One live chain at a time: they need the computer's time.
static ALONE: Mutex<()> = Mutex::new(());

fn helper() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_sx-probe"))
}

/// Wine and the programs for Windows, when the racks of these tests are to be
/// those under Wine.
fn wine() -> Option<[PathBuf; 2]> {
    let said = |name| std::env::var_os(name).map(PathBuf::from);
    Some([said("SMIXER_TEST_WINE")?, said("SMIXER_TEST_WINDOWS")?])
}

/// The test plug-in, once for each of `settings`, for a chain that has its home
/// there.
fn plugins(home: &Home, folder: &Path, settings: &[Settings]) -> Vec<Plugin> {
    let file = match wine().filter(|_| *home != Home::Here) {
        Some([_, windows]) => {
            let file = folder.join("sx-testplug-windows.vst3");
            std::fs::copy(windows.join("sx_testplug.dll"), &file).expect("it was built");
            file
        }
        None => sx_testplug::install(folder).expect("the test plug-in was built"),
    };
    settings
        .iter()
        .map(|settings| Plugin {
            file: file.clone(),
            state: Some(SavedState::raw(settings.to_state())),
        })
        .collect()
}

/// A tone that never stands still at the end of a quantum.
fn tone(frame: usize) -> f64 {
    let turns = frame as f64 * 997.0 / f64::from(RATE);
    0.5 * (std::f64::consts::TAU * turns).sin()
}

/// What a quantum may sound like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    /// Nothing, because nothing was sent then.
    Nothing,
    /// The plug-ins' sound.
    Plugins,
    /// The sound as it was sent, at the same place in time.
    Dry,
    /// From the dry sound to the plug-ins'.
    Rise,
    /// From the plug-ins' sound to the dry one.
    Fade,
    /// The plug-ins' sound is missing: the last sample's distance from the dry
    /// sound dies away.
    Fall,
}

impl Heard {
    /// The sample `frame` frames into the quantum. `dry` and `wet` are the two
    /// sounds there, `step` the distance of the last sample from the dry sound.
    fn sample(self, frame: usize, dry: f64, wet: f64, step: f64) -> f64 {
        let share = (frame + 1) as f64 / QUANTUM as f64;
        match self {
            Self::Nothing => 0.0,
            Self::Plugins => wet,
            Self::Dry => dry,
            Self::Rise => dry + (wet - dry) * share,
            Self::Fade => wet + (dry - wet) * share,
            Self::Fall => dry + step * (1.0 - share),
        }
    }

    /// Whether `next` can come after this one without a jump.
    fn leads_to(self, next: Self) -> bool {
        match self {
            Self::Nothing => true,
            Self::Plugins | Self::Rise => {
                matches!(next, Self::Plugins | Self::Fade | Self::Fall)
            }
            // `Fall` from the dry sound is the dry sound moving.
            Self::Dry | Self::Fade | Self::Fall => {
                matches!(next, Self::Dry | Self::Rise | Self::Fall)
            }
        }
    }
}

/// A live chain with a tone running through it.
struct Run {
    plugins: Vec<Plugin>,
    chain: LiveChain,
    keeper: Option<Keeper>,
    gain: f64,
    sent: Vec<f64>,
    heard: Vec<f64>,
    /// Quanta that are with the plug-ins, and frames of the one after them.
    quanta: u64,
    gathered: usize,
    /// Frames of the first quantum that count as through.
    begin: usize,
    /// The delay the chain told, quantum by quantum, before it was heard.
    latencies: Vec<usize>,
    events: Vec<Event>,
    due: Instant,
    /// Dropped last, as is the right to run.
    _folder: tempfile::TempDir,
    _alone: MutexGuard<'static, ()>,
}

impl Run {
    fn open(home: &Home, settings: &[Settings]) -> Self {
        Self::open_as(&setting(home), settings)
    }

    fn open_as(setting: &Setting, settings: &[Settings]) -> Self {
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().expect("a folder");
        let plugins = plugins(&setting.home, folder.path(), settings);
        let (chain, keeper) =
            LiveChain::open(helper(), &plugins, setting).expect("the chain starts");
        let (place, of) = setting.turn;
        let begin = QUANTUM * place / of;
        Self {
            plugins,
            chain,
            keeper: Some(keeper),
            gain: settings.iter().map(|settings| settings.gain).product(),
            sent: Vec::new(),
            heard: Vec::new(),
            quanta: 0,
            gathered: begin,
            begin,
            latencies: Vec::new(),
            events: Vec::new(),
            due: Instant::now(),
            _folder: folder,
            _alone: alone,
        }
    }

    fn keeper(&self) -> &Keeper {
        self.keeper.as_ref().expect("the keeper is still there")
    }

    /// Runs `sound` through the chain in blocks of `block` frames, without
    /// memory for the sound half, and with the opposite on the right.
    fn process(&mut self, sound: &[f64], block: usize) {
        let mut left = sound.to_vec();
        let mut right: Vec<f64> = sound.iter().map(|sample| -sample).collect();
        for (left, right) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
            assert_no_alloc(|| self.chain.process([left, right], [&[], &[]]));
        }
        assert!(left.iter().zip(&right).all(|(left, right)| *left == -right));
        let gathered = self.gathered + sound.len();
        self.quanta += (gathered / QUANTUM) as u64;
        self.gathered = gathered % QUANTUM;
        self.sent.extend_from_slice(sound);
        self.heard.append(&mut left);
        if let Some(keeper) = &self.keeper {
            self.events.extend(keeper.events());
        }
    }

    fn restart(&mut self) {
        assert_no_alloc(|| self.chain.restart());
        self.gathered = self.begin;
    }

    /// Waits until the plug-ins are done with every quantum they got: then
    /// nothing is missed, however slow the computer is.
    fn wait(&self) {
        self.status(|status| status.quanta == self.quanta && status.done == status.quanta);
    }

    /// The numbers, once they are as `wanted`.
    fn status(&self, wanted: impl Fn(&Status) -> bool) -> Status {
        let start = Instant::now();
        loop {
            let status = self.keeper().status();
            if wanted(&status) {
                return status;
            }
            assert!(
                start.elapsed() < LONGEST_WAIT,
                "{} quanta were sent: {status:?}, {:?}",
                self.quanta,
                self.keeper().events().collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends the next quantum of the tone when it is due, with `sample` in the
    /// middle of it.
    fn send(&mut self, sample: Option<f64>) {
        let from = self.sent.len();
        let mut sound: Vec<f64> = (from..from + QUANTUM).map(tone).collect();
        if let Some(sample) = sample {
            sound[QUANTUM / 2] = sample;
        }
        std::thread::sleep(self.due.saturating_duration_since(Instant::now()));
        let quantum = Duration::from_secs_f64(QUANTUM as f64 / f64::from(RATE));
        // Late is late: the sound does not catch up.
        self.due = (self.due + quantum).max(Instant::now());
        self.latencies.push(self.chain.latency());
        self.process(&sound, BLOCK);
    }

    /// Sends the tone until `done`, which `what` names.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < LONGEST_WAIT,
                "not in a minute: {what}; {:?}, {:?}",
                self.events,
                self.keeper().status()
            );
            self.send(None);
        }
    }

    /// Sends the tone until the plug-ins have been heard for a while.
    fn until_plugins(&mut self) {
        self.until("the plug-ins are heard", |run| {
            let quanta = run.latencies.len();
            quanta > 8 && (quanta - 4..quanta).all(|quantum| run.judge(quantum) == Heard::Plugins)
        });
    }

    /// Sends `sample` in the tone and then the tone until `done`, which `what`
    /// names, and returns the quantum it was in. A busy computer may lose that
    /// quantum before the plug-ins get it; then it is sent again.
    fn provoke(&mut self, sample: f64, what: &str, done: impl Fn(&Self) -> bool) -> usize {
        loop {
            let quantum = self.latencies.len();
            self.send(Some(sample));
            // Three seconds, longer than anything takes that is provoked.
            let given_up = quantum + 300;
            self.until(what, |run| done(run) || run.latencies.len() == given_up);
            if done(self) {
                return quantum;
            }
        }
    }

    /// Takes the plug-ins down with `sample`, for the `times`th time.
    fn fail(&mut self, sample: f64, times: usize) -> usize {
        self.provoke(sample, "the failure is reported", |run| {
            run.failures().len() == times
        })
    }

    /// Sends the tone until the process was started again `times` times and the
    /// plug-ins are heard. Right after a failure their sound from before it
    /// still is.
    fn until_back(&mut self, times: usize) {
        self.until("the process is back", |run| {
            let back = |event: &&Event| matches!(event, Event::Back { .. });
            run.events.iter().filter(back).count() == times
        });
        self.until_plugins();
    }

    /// What went wrong with the process. That the plug-ins do not keep up may
    /// be the computer's fault.
    fn failures(&self) -> Vec<&Event> {
        let failed = |event: &&Event| match event {
            Event::Failed { how, .. } => *how != Failure::TooSlow,
            _ => false,
        };
        self.events.iter().filter(failed).collect()
    }

    fn waits(&self) -> Vec<u64> {
        let wait = |event: &&Event| match event {
            Event::Failed { again_in, .. } => again_in.as_secs(),
            _ => 0,
        };
        self.failures().iter().map(wait).collect()
    }

    /// What was heard in `quantum`.
    fn judge(&self, quantum: usize) -> Heard {
        let first = quantum * QUANTUM;
        let latency = self.latencies[quantum];
        let dry = |frame: usize| match frame.checked_sub(latency) {
            Some(sent) => self.sent[sent],
            None => 0.0,
        };
        let step = match first.checked_sub(1) {
            Some(last) => self.heard[last] - dry(last),
            None => 0.0,
        };
        let is = |heard: &Heard| {
            (0..QUANTUM).all(|frame| {
                let dry = dry(first + frame);
                // A little more than what 32 bits round off.
                let near = 1e-6 * dry.abs().max(1.0);
                let sample = heard.sample(frame, dry, dry * self.gain, step);
                (self.heard[first + frame] - sample).abs() < near
            })
        };
        let kinds = [
            Heard::Nothing,
            Heard::Plugins,
            Heard::Dry,
            Heard::Rise,
            Heard::Fade,
            Heard::Fall,
        ];
        kinds.into_iter().find(is).unwrap_or_else(|| {
            panic!(
                "quantum {quantum} is nothing that may be heard: {:?} for {:?}",
                &self.heard[first..first + 4],
                (first..first + 4).map(dry).collect::<Vec<_>>()
            )
        })
    }

    /// What was heard in every quantum, with no jump between them and as many of
    /// them without the plug-ins as the chain reports.
    fn verdict(&self) -> Vec<Heard> {
        let heard: Vec<Heard> = (0..self.latencies.len())
            .map(|quantum| self.judge(quantum))
            .collect();
        for (quantum, pair) in heard.windows(2).enumerate() {
            assert!(
                pair[0].leads_to(pair[1]),
                "a jump after quantum {quantum}: {heard:?}"
            );
        }
        heard
    }

    /// [`verdict`](Self::verdict), for a chain that was never switched off.
    fn verdict_as_reported(&self) -> Vec<Heard> {
        let heard = self.verdict();
        let count = |kinds: &[Heard]| heard.iter().filter(|heard| kinds.contains(heard)).count();
        let dry = count(&[Heard::Dry, Heard::Fall]) as u64;
        // The one decided last is not heard yet, and what is missing before
        // there is any sound cannot be heard.
        let unheard = count(&[Heard::Nothing]) as u64 + 1;
        let status = self.status(|status| status.quanta == self.quanta);
        assert!(
            (dry..=dry + unheard).contains(&status.dry),
            "{dry} dry: {status:?}, {heard:?}"
        );
        assert!(dry == 0 || self.events.len() > 1, "{:?}", self.events);
        heard
    }
}

const QUARTER: Settings = Settings {
    gain: 0.25,
    delay: 480,
    cut: 0.0,
    most: f64::INFINITY,
};

fn a_live_chain_and_a_steady_one_give_the_same_samples_at_the_delay_they_tell(home: &Home) {
    let settings = [
        QUARTER,
        Settings {
            gain: 0.5,
            delay: 1000,
            ..Settings::default()
        },
    ];
    let latency = ADDED + 480 + 1000;
    // One of the turns of several chains moves nothing in the sound.
    let third = Setting {
        turn: (3, 11),
        ..setting(home)
    };
    let mut run = Run::open_as(&third, &settings);
    let folder = tempfile::tempdir().expect("a folder");
    let same = plugins(&Home::Here, folder.path(), &settings);
    let mut steady = SteadyChain::open(helper(), &same, RATE, QUANTUM).expect("the chain starts");
    assert_eq!(run.chain.latency(), latency);
    assert_eq!(steady.latency(), latency);

    // Twice one impulse, silence, and then a tone, in blocks of any size.
    let frames = 24 * QUANTUM;
    let sound: Vec<f64> = (0..frames)
        .map(|frame| match frame {
            300 => 1.0,
            0..10_000 => 0.0,
            _ => tone(frame),
        })
        .collect();
    let mut sizes = [BLOCK, 1, 1000, QUANTUM, 77].into_iter().cycle();
    for again in [false, true] {
        if again {
            // In the middle of a quantum, with a tone on its way.
            run.restart();
            steady.restart();
            run.heard.clear();
        }
        let mut computed = Vec::new();
        while computed.len() < frames {
            let from = computed.len();
            let size = sizes.next().expect("endless").min(frames - from);
            let sound = &sound[from..from + size];
            run.process(sound, size);
            let (mut left, mut right) = (sound.to_vec(), sound.to_vec());
            steady.process([&mut left, &mut right], [&[], &[]]);
            assert_eq!(left, right);
            computed.extend(left);
            run.wait();
            // It is the same for every sound, also where one begins or ends.
            if let Some(gain) = run.keeper().gain() {
                let wanted = 20.0 * 0.125_f64.log10();
                assert!((gain - wanted).abs() < 1e-3, "{gain}, not {wanted}");
            }
        }
        assert!(run.keeper().gain().is_some());

        assert_eq!(run.heard, computed);
        let first = computed.iter().position(|sample| *sample != 0.0);
        assert_eq!(first, Some(300 + latency));
        assert_eq!(computed[300 + latency], 0.125);
        for (frame, sample) in computed.iter().enumerate().skip(latency) {
            assert!((sample - 0.125 * sound[frame - latency]).abs() < 1e-7);
        }
        // Leaves a quantum half full.
        run.process(&sound[..700], 700);
        steady.process([&mut sound[..700].to_vec(), &mut [0.0; 700]], [&[], &[]]);
    }
    steady.check().expect("nothing went wrong");
    let status = run.keeper().status();
    assert_eq!((status.missed, status.dry), (0, 0), "{status:?}");
}

fn sound_that_comes_in_a_burst_is_not_missed(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    // What the mixer makes up for a hole, and all the room there is.
    for frames in [
        2048,
        2048,
        128,
        3 * QUANTUM,
        77,
        2048,
        3 * QUANTUM,
        3 * QUANTUM,
    ] {
        let from = run.sent.len();
        let sound: Vec<f64> = (from..from + frames).map(tone).collect();
        run.process(&sound, BLOCK);
        run.wait();
    }
    let status = run.keeper().status();
    assert_eq!((status.missed, status.dry), (0, 0), "{status:?}");
    let latency = run.chain.latency();
    for (frame, sample) in run.heard.iter().enumerate().skip(latency) {
        assert!((sample - 0.25 * tone(frame - latency)).abs() < 1e-7);
    }
}

#[test]
#[should_panic(expected = "left: 1")]
fn memory_taken_in_the_sound_thread_is_noticed() {
    assert_no_alloc(|| std::mem::forget(std::hint::black_box(vec![1_u8; 100])));
}

fn the_dry_sound_forgets_too(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    drop(run.keeper.take());
    for _ in 0..8 {
        run.send(None);
    }
    run.restart();
    let (from, latency) = (run.sent.len(), run.chain.latency());
    for _ in 0..8 {
        run.send(None);
    }
    for (frame, sample) in run.heard.iter().enumerate().skip(from) {
        let sent = if frame < from + latency {
            0.0
        } else {
            run.sent[frame - latency]
        };
        assert_eq!(*sample, sent, "{frame}");
    }
}

/// The plug-ins are taken down by `sample` in the middle of a tone, and are
/// missing from `missing` quanta later on.
fn failure(home: &Home, sample: f64, how: Failure, missing: usize) {
    // The delay of the de-esser: as long as that, a plug-in that starts again
    // gives silence.
    let settings = Settings {
        gain: 0.25,
        delay: 6144,
        ..Settings::default()
    };
    let mut run = Run::open(home, &[settings]);
    run.until_plugins();
    let before = run.keeper().status().process;
    let failed = run.fail(sample, 1);
    run.until_back(1);

    let heard = run.verdict_as_reported();
    assert!(
        matches!(heard[failed + missing], Heard::Fall | Heard::Dry),
        "{:?}",
        &heard[failed..=failed + missing]
    );
    let Event::Failed {
        how: reported,
        plugin,
        reason,
        again_in,
    } = run.failures()[0]
    else {
        panic!("no failure")
    };
    assert_eq!(*reported, how, "{reason}");
    assert_eq!(*again_in, Duration::ZERO);
    if how != Failure::Unusable {
        let name = concat!("sx-testplug ", env!("CARGO_PKG_VERSION"));
        assert_eq!(plugin.as_deref(), Some(name), "{reason}");
    }
    assert_eq!(run.failures().len(), 1, "{:?}", run.events);
    // Another process with the same settings.
    assert_ne!(run.keeper().status().process, before);
    assert_eq!(saves(&run), settings);
}

/// The settings that the only plug-in saves now.
fn saves(run: &Run) -> Settings {
    let saved = run.keeper().save().expect("the plug-in saves");
    let [Some(saved)] = &saved[..] else {
        panic!("one plug-in that saves: {saved:?}");
    };
    Settings::from_state(saved.as_bytes()).expect("its settings")
}

fn a_crash_leaves_the_dry_sound_until_the_plug_in_is_back(home: &Home) {
    // The quantum with the crash in it is the first that is missing.
    failure(home, CRASH, Failure::Crashed, 4);
}

/// Where a process runs, as Windows itself says it: its processors, one bit
/// each, and its priority.
#[cfg(windows)]
fn runs_where(process: u32) -> String {
    let ask =
        format!("$p = Get-Process -Id {process}; \"$($p.ProcessorAffinity) $($p.PriorityClass)\"");
    let told = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &ask])
        .output()
        .expect("PowerShell runs");
    String::from_utf8_lossy(&told.stdout).trim().to_string()
}

/// How Windows scales what `window` shows, and what the plug-in put in it: 0
/// when it is told of an unscaled screen and Windows blows it up, 2 when it is
/// told of each screen's pixels.
#[cfg(windows)]
#[allow(unsafe_code)] // Windows' own functions.
fn told_of_the_screen(window: sx_window::Window) -> [i32; 2] {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::HiDpi::{
        GetAwarenessFromDpiAwarenessContext, GetWindowDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GW_CHILD, GetWindow};

    // SAFETY: plain questions; Windows itself checks the handle.
    let told = |window: HWND| unsafe {
        GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(window)).0
    };
    let window = HWND(window.handle as usize as *mut std::ffi::c_void);
    // SAFETY: as above.
    let plug_in = unsafe { GetWindow(window, GW_CHILD) }.expect("the plug-in put one in it");
    [told(window), told(plug_in)]
}

/// The plug-ins in use draw as large as they are told, but take a press as if
/// the screen were not scaled. On one of 125 % the menus did not open, because
/// each press hit something else (26.12.2026). Before that the two windows were
/// told of different screens, and a part of the outer one was black.
#[cfg(windows)]
fn a_plug_in_and_its_window_know_nothing_of_a_scaled_screen(home: &Home) {
    let variables = [(sx_testplug::WINDOW.into(), "1".into())];
    let setting = Setting {
        variables: variables.into(),
        ..setting(home)
    };
    let run = Run::open_as(&setting, &[QUARTER]);
    let window = run.keeper().open_window(0).expect("it has a window");
    assert_eq!(told_of_the_screen(window), [0, 0]);
}

#[cfg(windows)]
fn the_process_runs_where_it_is_told_after_a_crash_too(home: &Home) {
    use sx_host::Priority;

    let room = Room::new(Some(&[0]), Some(Priority::BelowNormal)).expect("it can be");
    let mut run = Run::open_as(
        &Setting {
            room,
            ..setting(home)
        },
        &[QUARTER],
    );
    let first = run.keeper().status().process.expect("it runs");
    assert_eq!(runs_where(first), "1 BelowNormal");
    run.until_plugins();
    run.fail(CRASH, 1);
    run.until_back(1);
    let second = run.keeper().status().process.expect("it runs again");
    assert_ne!(first, second);
    assert_eq!(runs_where(second), "1 BelowNormal");
}

fn a_hang_leaves_the_dry_sound_until_the_plug_in_is_back(home: &Home) {
    failure(home, HANG, Failure::Hung, 4);
}

fn a_sample_that_is_no_number_is_never_heard(home: &Home) {
    // It goes through the plug-in's own delay of six quanta first.
    failure(home, SPOIL, Failure::Unusable, 4 + 6);
}

fn a_stall_too_long_is_covered_and_the_plug_in_plays_on(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    let process = run.keeper().status().process;
    let start = Instant::now();
    let mut covered = 0;
    while covered < 3 {
        assert!(start.elapsed() < LONGEST_WAIT, "{covered} stalls covered");
        let stalled = run.latencies.len();
        // Three quanta are 32 ms, the lanes are full after 53. When the test
        // itself is as late as the plug-in, nobody hears the stall.
        run.send(Some(stall(45)));
        run.until("the stall is over", |run| {
            run.latencies.len() == stalled + 8
        });
        run.until_plugins();
        let heard: Vec<Heard> = (stalled..run.latencies.len())
            .map(|quantum| run.judge(quantum))
            .collect();
        covered += usize::from(heard.contains(&Heard::Fall) && heard.contains(&Heard::Rise));
    }
    run.verdict_as_reported();
    let status = run.status(|status| status.load > 0.0);
    assert!(status.longest >= Duration::from_millis(45), "{status:?}");
    let missed = |event: &Event| matches!(event, Event::Missed { .. });
    assert!(run.events.iter().any(missed), "{:?}", run.events);
    assert!(run.failures().is_empty(), "{:?}", run.events);
    assert_eq!(run.keeper().status().process, process);
}

fn the_settings_saved_last_come_back(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    // The plug-in's own change of its settings, saved.
    let changed = Settings {
        delay: 960,
        ..QUARTER
    };
    run.provoke(LONGER, "the delay is another", |run| {
        run.chain.latency() == ADDED + 960
    });
    assert_eq!(saves(&run), changed);
    run.until_plugins();
    run.fail(CRASH, 1);
    run.until_back(1);
    assert_eq!(run.chain.latency(), ADDED + 960);
    run.verdict_as_reported();
}

/// The setting `title` of the only plug-in, as it is now.
fn knob(run: &Run, title: &str) -> Knob {
    let knobs = run
        .keeper()
        .knobs(0)
        .expect("the plug-in says its settings");
    let knob = knobs.into_iter().find(|knob| knob.title == title);
    knob.expect("it has this setting")
}

fn a_plug_in_that_plays_says_its_settings_and_is_turned(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    let learn = knob(&run, "Learn On/Off");
    assert_eq!((learn.at, learn.steps, learn.automatic), (0.0, 1, true));
    let turn = |run: &Run, id, at| run.keeper().turn(0, id, at);
    turn(&run, learn.id, 1.0).expect("it learns");
    run.until("it has learned", |run| knob(run, "Cut").at == LEARNED.0);
    // As the real ones: nobody but the host turns it off.
    assert_eq!(knob(&run, "Learn On/Off").at, 1.0);
    let gain = knob(&run, "Gain");
    assert_eq!((gain.at, gain.steps), (LEARNED.1, 0));
    turn(&run, gain.id, QUARTER.gain).expect("it is turned back");
    // What was on its way then has the gain from before, or both.
    (0..12).for_each(|_| run.send(None));
    run.gain = QUARTER.gain * (1.0 - LEARNED.0);
    run.until_plugins();
    let learned = Settings {
        cut: LEARNED.0,
        ..QUARTER
    };
    assert_eq!(saves(&run), learned);
    turn(&run, 99, 1.0).expect_err("there is no such setting");
    run.keeper().knobs(1).expect_err("there is one plug-in");
}

fn a_new_delay_is_told_when_it_is_heard(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    assert!(run.latencies.iter().all(|&told| told == ADDED + 480));
    run.provoke(LONGER, "the delay is another", |run| {
        run.chain.latency() == ADDED + 960
    });
    let changed = Event::LatencyChanged {
        frames: ADDED + 960,
    };
    run.until("the new delay is reported", |run| {
        run.events.contains(&changed)
    });
    run.until_plugins();
    // Every quantum was where the chain told at that moment.
    run.verdict_as_reported();
    assert!(run.failures().is_empty(), "{:?}", run.events);
}

fn a_plug_in_that_keeps_announcing_its_delay_is_heard_all_the_same(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    let announced = |run: &Run| {
        let changed = |event: &&Event| matches!(event, Event::LatencyChanged { .. });
        run.events.iter().filter(changed).count()
    };
    run.provoke(RESTLESS, "three announcements are answered", |run| {
        announced(run) >= 3
    });
    let start = Instant::now();
    run.until_plugins();
    for _ in 0..200 {
        run.send(None);
    }
    // One more after three, and then one in ten seconds.
    let more = 1 + start.elapsed().as_secs() as usize / 10;
    assert!(announced(&run) <= 3 + more, "{:?}", run.events);
    run.verdict_as_reported();
    assert!(run.failures().is_empty(), "{:?}", run.events);
}

fn switched_off_and_on_the_sound_stays_in_its_place(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    // Sound that starts late is no hang, and takes a while at first.
    std::thread::sleep(Duration::from_millis(1200));
    run.send(Some(stall(100)));
    run.until_plugins();
    let process = run.keeper().status().process;
    assert!(run.keeper().is_on());
    run.keeper().set_on(false, 0);
    for _ in 0..12 {
        run.send(None);
    }
    let dry = run.latencies.len() - 8..run.latencies.len();
    assert!(dry.clone().all(|quantum| run.judge(quantum) == Heard::Dry));
    run.keeper().set_on(true, 0);
    run.until_plugins();
    let heard = run.verdict();
    assert!(heard[dry.end..].contains(&Heard::Rise), "{heard:?}");
    assert_eq!(run.keeper().status().process, process);
    assert!(run.failures().is_empty(), "{:?}", run.events);
}

fn after_three_failures_the_next_start_waits(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    for times in 1..=3 {
        run.fail(CRASH, times);
        run.until_back(times);
    }
    run.fail(CRASH, 4);
    assert_eq!(run.waits(), [0, 0, 0, 10]);
    for _ in 0..40 {
        run.send(None);
    }
    let heard = run.verdict_as_reported();
    assert!(heard[heard.len() - 30..].iter().all(|h| *h == Heard::Dry));
    assert_eq!(run.keeper().status().process, None);
    assert!(matches!(run.keeper().save(), Err(HostError::Down)));
}

fn a_process_that_does_not_start_is_tried_again(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    // A library in use can be renamed on Windows too.
    let file = run.plugins[0].file.clone();
    let away = file.with_extension("away");
    std::fs::rename(&file, &away).expect("renamed");
    run.fail(CRASH, 4);
    std::fs::rename(&away, &file).expect("renamed back");
    assert_eq!(run.waits(), [0, 0, 0, 10]);
    let not_started =
        |event: &&&Event| matches!(event, Event::Failed { how, .. } if *how == Failure::NotStarted);
    let failures = run.failures();
    assert_eq!(
        failures.iter().filter(not_started).count(),
        3,
        "{failures:?}"
    );
    run.until_back(1);
    run.verdict_as_reported();
}

fn a_delay_too_long_to_make_up_for_is_refused(home: &Home) {
    let folder = tempfile::tempdir().expect("a folder");
    let settings = Settings {
        delay: RATE + 1,
        ..QUARTER
    };
    let plugins = plugins(home, folder.path(), &[settings]);
    let opened = LiveChain::open(helper(), &plugins, &setting(home));
    let frames = ADDED + settings.delay as usize;
    assert!(matches!(opened, Err(HostError::TooLong { frames: told }) if told == frames));
}

fn a_delay_that_becomes_too_long_ends_with_the_settings_saved_last(home: &Home) {
    let settings = Settings {
        delay: 60_000,
        ..QUARTER
    };
    let mut run = Run::open(home, &[settings]);
    run.until_plugins();
    run.fail(LONGER, 1);
    run.until_back(1);
    let failures = run.failures();
    let Event::Failed { how, reason, .. } = failures[0] else {
        panic!("no failure")
    };
    assert_eq!(*how, Failure::Unusable);
    assert!(reason.contains("124096 frames"), "{reason}");
    assert_eq!(run.chain.latency(), ADDED + 60_000);
    run.verdict_as_reported();
}

fn a_chain_that_is_too_slow_again_and_again_is_left_out_for_a_while(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    let process = run.keeper().status().process;
    let start = Instant::now();
    let too_slow = |run: &Run| {
        run.events.iter().find_map(|event| match event {
            Event::Failed { how, again_in, .. } if *how == Failure::TooSlow => Some(*again_in),
            _ => None,
        })
    };
    // Every one of them is longer than there is room for.
    while too_slow(&run).is_none() {
        assert!(start.elapsed() < LONGEST_WAIT, "{:?}", run.events);
        let next = run.latencies.len() + 40;
        run.send(Some(stall(100)));
        run.until("the stall is over", |run| {
            run.latencies.len() == next || too_slow(run).is_some()
        });
    }
    assert_eq!(too_slow(&run), Some(Duration::from_secs(10)));
    assert!(run.status(|status| status.resting).process.is_some());
    // Longer than the plug-ins need to be heard again.
    let from = run.latencies.len() + 4;
    for _ in 0..100 {
        run.send(None);
    }
    let heard = run.verdict_as_reported();
    assert!(heard[from..].iter().all(|h| *h == Heard::Dry), "{heard:?}");
    run.until_plugins();
    run.verdict_as_reported();
    assert!(run.failures().is_empty(), "{:?}", run.events);
    let status = run.keeper().status();
    assert_eq!((status.process, status.resting), (process, false));
}

fn without_its_keeper_the_chain_goes_on_dry(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    drop(run.keeper.take());
    for _ in 0..8 {
        run.send(None);
    }
    let heard = run.verdict();
    assert_eq!(heard.last(), Some(&Heard::Dry), "{heard:?}");
    assert_eq!(run.chain.latency(), ADDED + 480);
}

#[test]
fn a_keeper_can_be_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Keeper>();
}

fn a_plug_in_without_a_window_says_so_and_plays_on(home: &Home) {
    let mut run = Run::open(home, &[QUARTER]);
    run.until_plugins();
    let opened = run.keeper().open_window(0);
    assert!(matches!(opened, Err(HostError::Plugin(_))), "{opened:?}");
    assert!(run.keeper().open_window(7).is_err());
    let closed = run.keeper().close_window(0);
    assert!(closed.is_ok(), "{closed:?}");
    assert!(matches!(run.keeper().has_window(), Ok(false)));
    run.until_plugins();
    assert!(run.failures().is_empty(), "{:?}", run.events);
}

#[test]
fn a_render_says_when_a_plug_in_failed_on_the_way() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugins = plugins(&Home::Here, folder.path(), &[QUARTER]);
    for (sample, expected) in [
        (0.5, None),
        (CRASH, Some("the helper exited")),
        (SPOIL, Some("no number")),
        (LONGER, Some("changed its delay")),
    ] {
        let mut chain =
            SteadyChain::open(helper(), &plugins, RATE, QUANTUM).expect("the chain starts");
        let mut sound: Vec<f64> = (0..12 * QUANTUM).map(tone).collect();
        sound[QUANTUM / 2] = sample;
        let (mut left, mut right) = (sound.clone(), sound.clone());
        chain.process([&mut left, &mut right], [&[], &[]]);
        assert!(left.iter().all(|sample| sample.is_finite()));
        // From the failure on there is the dry sound.
        let gain = if [CRASH, SPOIL].contains(&sample) {
            1.0
        } else {
            QUARTER.gain
        };
        for frame in 8 * QUANTUM..left.len() {
            let expected = gain * sound[frame - chain.latency()];
            assert!((left[frame] - expected).abs() < 1e-7, "{sample}: {frame}");
        }
        // The answer stays the same.
        for _ in 0..2 {
            match (chain.check(), expected) {
                (Ok(()), None) => {}
                (Err(HostError::Plugin(reason)), Some(expected)) => {
                    assert!(reason.contains(expected), "{reason}");
                }
                (other, _) => panic!("{other:?} for {sample}"),
            }
        }
    }
}
