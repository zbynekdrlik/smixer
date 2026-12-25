//! `sx-probe window`: whether a plug-in's window can be shown and worked from
//! elsewhere (#7). It opens the window behind the others, does what the steps
//! file says and writes a picture after each step, with the settings that
//! changed. The pointer and the keyboard of the computer stay with whoever sits
//! there.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use clap::Args;
use sx_host::{Chain, Parameter, Sound};
use sx_window::answers::{self, Answers};
use sx_window::{Hand, Input, NOTCH, Picture, Pictures, Settings, Spot, Window, WindowError};

use crate::steps::{self, Pixel, Step};

/// How long the window has for its answer to a step.
const SETTLE: Duration = Duration::from_millis(500);
/// A hand moves on so often, and a press takes four times as long.
const MOVE: Duration = Duration::from_millis(16);
/// For the first picture; the capture itself gives up sooner.
const FIRST: Duration = Duration::from_secs(20);
/// Of the values a setting goes through in one step so many are printed.
const VALUES: usize = 64;

#[derive(Args)]
pub struct WindowArgs {
    /// The plug-in's file, or `file=settings` with its saved settings
    plugin: String,
    /// Print every setting of the plug-in: its number, name, unit, place from 0
    /// to 1, value, steps, and whether it may change while it plays
    #[arg(long)]
    list: bool,
    /// The folder for the pictures; without it the window stays closed
    #[arg(long, required_unless_present = "list")]
    out: Option<PathBuf>,
    /// A file with what to do in the window, a step in each line
    #[arg(long, requires = "out")]
    steps: Option<PathBuf>,
    /// When the plug-in asks Windows for the pointer, answer with the place of
    /// the hand: while it handles an `input`, or as long as the `hand` is there
    #[arg(long, value_name = "input|hand")]
    answers: Option<Answers>,
    /// The most pictures in one second
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=60))]
    per_second: u32,
    /// End after so many seconds, whatever happens
    #[arg(long, default_value_t = 300)]
    longest: u64,
}

type Outcome<T> = Result<T, Box<dyn Error>>;

pub fn run(args: &WindowArgs) -> Outcome<()> {
    let steps = match &args.steps {
        Some(file) => {
            let text = std::fs::read_to_string(file);
            let text = text.map_err(|error| format!("{}: {error}", file.display()))?;
            steps::read(&text).map_err(|error| format!("{}: {error}", file.display()))?
        }
        None => Vec::new(),
    };
    let plugin = crate::plugin(&args.plugin)?;
    end_after(Duration::from_secs(args.longest));

    let variables = args
        .answers
        .map(|answers| (answers::VARIABLE.into(), answers.variable([&*plugin.file])));
    let sound = Sound {
        rate: 96_000,
        block: 1024,
        live: true,
    };
    let mut chain = Chain::open_with(
        &std::env::current_exe()?,
        &[plugin],
        sound,
        variables.into_iter().collect(),
    )?;
    println!("{}, process {}", chain.names()[0], chain.process_id());
    if args.list {
        list(&chain.parameters(0)?);
    }
    let Some(folder) = &args.out else {
        return Ok(());
    };
    std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;

    let before = (chain.state(0)?, chain.parameters(0)?);
    let worked = open(&mut chain, args, folder).and_then(|mut probe| probe.work(&steps, before));
    // Also after an error: a window that disappears with its process has no time
    // to put away what it holds.
    let closed = chain.close_window(0);
    worked?;
    Ok(closed?)
}

/// The plug-in's process ends with this one.
fn end_after(longest: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(longest);
        eprintln!("ended after {} s, as asked", longest.as_secs());
        std::process::exit(1);
    });
}

fn list(parameters: &[Parameter]) {
    println!("number\tname\tunit\tplace\tvalue\tsteps\twhile it plays");
    for parameter in parameters {
        println!(
            "{}\t{}\t{}\t{:.4}\t{}\t{}\t{}",
            parameter.id,
            parameter.title,
            parameter.unit,
            parameter.at,
            parameter.value,
            parameter.steps,
            if parameter.automatic { "yes" } else { "no" }
        );
    }
}

/// Opens the plug-in's window and begins to look at it.
fn open<'a>(chain: &'a mut Chain, args: &WindowArgs, folder: &Path) -> Outcome<Probe<'a>> {
    let window = Window {
        handle: chain.open_window(0)?,
        process: chain.process_id(),
    };
    window.to_the_back()?;
    let area = window.area()?;
    println!("the window is open, {} x {}", area.width, area.height);
    let settings = Settings {
        per_second: args.per_second,
        ..Settings::default()
    };
    let (tell, pictures) = channel();
    let started = Instant::now();
    let worker = Pictures::start(window, settings, move |picture| {
        // Nobody listens any more: the probe is at its end.
        let _ = tell.send(picture);
    })?;
    let hand = match args.answers {
        Some(_) => Hand::with_answers(window)?,
        None => Hand::new(window)?,
    };
    Ok(Probe {
        hand,
        window,
        answers: args.answers.is_some(),
        shown: Shown {
            _worker: worker,
            pictures,
            started,
            folder: folder.to_owned(),
            newest: None,
            end: None,
            took: Vec::new(),
            written: 0,
        },
        changed: Vec::new(),
        chain,
    })
}

struct Probe<'a> {
    /// Before the chain, whose window it works.
    hand: Hand,
    window: Window,
    answers: bool,
    shown: Shown,
    /// The settings that changed in this step, each with all its values.
    changed: Vec<(u64, Vec<f64>)>,
    chain: &'a mut Chain,
}

impl Probe<'_> {
    /// Does the steps, and says what became of the settings, which were `before`.
    fn work(&mut self, steps: &[(String, Step)], before: (Vec<u8>, Vec<Parameter>)) -> Outcome<()> {
        let end = Instant::now() + FIRST;
        while self.shown.newest.is_none() && self.shown.end.is_none() && Instant::now() < end {
            self.shown.wait(MOVE);
        }
        self.pause(SETTLE)?;
        self.shown.write("the window")?;
        self.changed.clear();
        let opened = (self.chain.state(0)?, self.chain.parameters(0)?);
        println!("opening the window changed the settings:");
        compare(&before, &opened);

        for (line, step) in steps {
            println!("{line}");
            match self.act(step) {
                Err(Stop::Missed(error)) => println!("  not done: {error}"),
                Err(Stop::End(error)) => return Err(error),
                Ok(()) => {}
            }
            self.pause(SETTLE)?;
            self.shown.write(line)?;
            self.say_changes();
        }

        let after = (self.chain.state(0)?, self.chain.parameters(0)?);
        println!("the steps changed the settings:");
        compare(&opened, &after);
        if self.answers {
            self.say_answers();
        }
        self.shown.say_all()
    }

    fn act(&mut self, step: &Step) -> Result<(), Stop> {
        match step {
            Step::Move(at) => self.give(&Input::Move(self.shown.spot(*at)))?,
            Step::Press(at) => {
                let at = self.shown.spot(*at);
                self.give(&Input::Press(at))?;
                self.pause(4 * MOVE)?;
                self.give(&Input::Release(at))?;
            }
            Step::Drag { from, to, at_once } => {
                // Where the picture is now: a drag may open something that moves
                // its corner.
                let way: Vec<Spot> = steps::path(*from, *to)
                    .into_iter()
                    .map(|at| self.shown.spot(at))
                    .collect();
                let pause = if *at_once { Duration::ZERO } else { MOVE };
                self.give(&Input::Press(self.shown.spot(*from)))?;
                self.pause(4 * pause)?;
                for at in way {
                    self.give(&Input::Move(at))?;
                    self.pause(pause)?;
                }
                self.give(&Input::Release(self.shown.spot(*to)))?;
            }
            Step::Wheel(at, notches) => {
                let at = self.shown.spot(*at);
                for _ in 0..notches.unsigned_abs() {
                    let turn = notches.signum() * NOTCH;
                    self.give(&Input::Wheel { at, turn })?;
                    self.pause(2 * MOVE)?;
                }
            }
            Step::Text(text) => self.give(&Input::Text(text.clone()))?,
            Step::Key(key) => self.give(&Input::Key(*key))?,
            Step::Set(id, at) => self.chain.set(0, *id, *at)?,
            Step::Wait(long) => self.pause(*long)?,
            Step::Picture => {}
        }
        Ok(())
    }

    fn give(&mut self, input: &Input) -> Result<(), Stop> {
        self.hand.act(input).map_err(|error| match error {
            WindowError::Nothing(_) | WindowError::NoField => Stop::Missed(error),
            _ => Stop::End(error.into()),
        })
    }

    /// Waits, and notes every value the plug-in tells and every picture meanwhile.
    /// Without a time to wait it does neither.
    fn pause(&mut self, long: Duration) -> Outcome<()> {
        let end = Instant::now() + long;
        while Instant::now() < end {
            self.shown.wait(MOVE.min(end - Instant::now()));
            for (id, at) in self.chain.changes(0)? {
                match self.changed.iter_mut().find(|(other, _)| *other == id) {
                    Some((_, values)) if values.last() == Some(&at) => {}
                    Some((_, values)) => values.push(at),
                    None => self.changed.push((id, vec![at])),
                }
            }
        }
        Ok(())
    }

    fn say_changes(&mut self) {
        if self.changed.is_empty() {
            println!("  no setting changed");
        }
        for (id, values) in std::mem::take(&mut self.changed) {
            let words = values.iter().take(VALUES).map(|at| {
                let words = self.chain.words(0, id, *at);
                // It may have none for a value on the way.
                words.unwrap_or_else(|_| format!("{at:.4}"))
            });
            let words = words.collect::<Vec<_>>().join(" > ");
            match values.len().saturating_sub(VALUES) {
                0 => println!("  setting {id}: {words}"),
                more => println!("  setting {id}: {words} and {more} more"),
            }
        }
    }

    /// What the plug-in asked Windows for, to see what it needs.
    fn say_answers(&self) {
        let report = match answers::report(self.window.process) {
            Ok(report) => report,
            Err(error) => return println!("answers: {error}"),
        };
        println!("answers; loaded files of the plug-in: {}", report.files);
        if report
            .functions
            .iter()
            .all(|function| function.answered_in == 0)
        {
            println!("  not possible for this plug-in: its import table has none of the functions");
        }
        for function in &report.functions {
            println!(
                "  {}: in the table of {}, asked {} times, answered with the hand {} times",
                function.name, function.answered_in, function.asked, function.answered
            );
        }
    }
}

/// Why a step was not done.
enum Stop {
    /// There was nothing to do it to. The next one may have better luck.
    Missed(WindowError),
    End(Box<dyn Error>),
}

impl<E: Into<Box<dyn Error>>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::End(error.into())
    }
}

/// Prints how the settings differ, those saved and those the plug-in tells.
fn compare(before: &(Vec<u8>, Vec<Parameter>), after: &(Vec<u8>, Vec<Parameter>)) {
    println!(
        "  what it saves is {}, {} bytes",
        if before.0 == after.0 {
            "the same"
        } else {
            "different"
        },
        after.0.len()
    );
    let mut same = true;
    for new in &after.1 {
        let old = before.1.iter().find(|old| old.id == new.id);
        if let Some(old) = old.filter(|old| old.at != new.at || old.value != new.value) {
            println!("  {} {}: {} > {}", new.id, new.title, old.value, new.value);
            same = false;
        }
    }
    if same {
        println!("  every value is the same");
    }
}

/// The pictures of the window.
struct Shown {
    _worker: Pictures,
    pictures: Receiver<Result<Picture, WindowError>>,
    started: Instant,
    folder: PathBuf,
    newest: Option<Picture>,
    /// Why there are no more.
    end: Option<WindowError>,
    /// How long each one took.
    took: Vec<Duration>,
    written: usize,
}

impl Shown {
    /// Takes the pictures that come within `long`.
    fn wait(&mut self, long: Duration) {
        let end = Instant::now() + long;
        loop {
            let rest = end.saturating_duration_since(Instant::now());
            match self.pictures.recv_timeout(rest) {
                Ok(Ok(picture)) => {
                    if self.took.is_empty() {
                        let after = self.started.elapsed().as_millis();
                        println!("the first picture came after {after} ms");
                    }
                    self.took.push(picture.took);
                    self.newest = Some(picture);
                }
                Ok(Err(error)) => {
                    println!("NO MORE PICTURES: {error}");
                    self.end = Some(error);
                }
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => return std::thread::sleep(rest),
            }
        }
    }

    /// The place in the window of a pixel in the newest picture.
    fn spot(&self, (x, y): Pixel) -> Spot {
        match &self.newest {
            Some(picture) => picture.spot(x, y),
            None => Spot { x, y },
        }
    }

    /// Writes the newest picture, whose number tells whether it is a new one.
    fn write(&mut self, step: &str) -> Outcome<()> {
        let number = self.written;
        self.written += 1;
        let Some(picture) = &self.newest else {
            println!("  no picture");
            return Ok(());
        };
        let word = step.split_whitespace().next().unwrap_or_default();
        let word = if number == 0 { "window" } else { word };
        let file = self.folder.join(format!("{number:02}-{word}.jpg"));
        std::fs::write(&file, &picture.jpeg)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let corner = match picture.corner {
            Spot { x: 0, y: 0 } => String::new(),
            Spot { x, y } => format!(", the window's corner at {x} {y}"),
        };
        println!(
            "  picture {} as {}: {} x {}{corner}, {} kB, took {} ms",
            picture.number,
            file.display(),
            picture.width,
            picture.height,
            picture.jpeg.len() / 1000,
            picture.took.as_millis()
        );
        Ok(())
    }

    /// How many there were. It is a failure when there are none.
    fn say_all(&mut self) -> Outcome<()> {
        let count = self.took.len();
        let sum: Duration = self.took.iter().sum();
        println!(
            "{count} pictures in {:.1} s, {} ms each, {} ms at most",
            self.started.elapsed().as_secs_f64(),
            sum.as_millis() / count.max(1) as u128,
            self.took.iter().max().map_or(0, Duration::as_millis)
        );
        self.end.take().map_or(Ok(()), |error| Err(error.into()))
    }
}
