//! The writer behind a ring, without a network: what the sound thread would
//! hand over is made up here.

use std::sync::atomic::AtomicU64;

use super::tap::Tap;
use super::*;
use crate::device::Arrivals;
use crate::{Block, Process};

const RATE: u64 = 1000;
/// The frames of the made-up blocks.
const FRAMES: usize = 10;

/// A recorder's writer thread with its ring in the test's hands.
struct Rig {
    folder: tempfile::TempDir,
    tap: Tap,
    arrivals: Arrivals,
    shared: Arc<Shared>,
    free: Arc<AtomicU64>,
    writer: JoinHandle<Result<Recording, RecordError>>,
}

fn section(channels: usize) -> Section {
    let mut text =
        "[dante]\nname = \"recorder-a\"\nstate = \"s\"\naddress = \"192.0.2.1\"\n".to_string();
    for channel in 1..=channels {
        text += &format!(
            "[[dante.receive]]\nlabel = \"In {channel}\"\nsource = \"Out {channel}@box\"\n"
        );
    }
    let mut section = Section::parse(&text, Path::new("")).unwrap();
    section.rate = RATE as u32;
    section
}

fn plan(folder: &Path) -> Plan {
    Plan {
        folder: folder.join("one"),
        frames: None,
        keep_free: 1000,
    }
}

/// What the frame `n` of the media clock sounds like in channel `channel`.
fn sample(channel: usize, n: u64) -> i32 {
    ((n * 7 + channel as u64) % 8_000_000) as i32 + 1
}

impl Rig {
    fn new(channels: usize, frames: Option<u64>) -> Rig {
        let folder = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::default());
        let free = Arc::new(AtomicU64::new(u64::MAX));
        let told = Arc::clone(&free);
        let plan = Plan {
            frames,
            ..plan(folder.path())
        };
        let writer = Writer::create(
            &section(channels),
            &plan,
            Arc::clone(&shared),
            Box::new(move || Ok(told.load(Ordering::Relaxed))),
        )
        .unwrap();
        let arrivals = Arrivals::new(channels);
        let (tap, taps) = ring(channels, RATE as u32, FRAMES, arrivals.clone());
        Rig {
            folder,
            tap,
            arrivals,
            shared,
            free,
            writer: std::thread::spawn(move || writer.run(taps)),
        }
    }

    /// Hands over the block at `start`, channel `c` coming in `later[c]`.
    fn block(&mut self, start: Option<u64>, later: &[u64]) {
        let mut input = Vec::new();
        for (channel, later) in later.iter().enumerate() {
            self.arrivals.note(channel, FRAMES as u64, *later, 0);
            input.extend((0..FRAMES as u64).map(|n| {
                start.map_or(0.0, |start| {
                    f64::from(sample(channel, start + n - later)) / 8_388_608.0
                })
            }));
        }
        let block = Block::new(FRAMES, &input, &mut []);
        self.tap.process(&mut match start {
            Some(start) => block.at(start),
            None => block,
        });
    }

    fn blocks(&mut self, starts: impl Iterator<Item = u64>, later: &[u64]) {
        for start in starts {
            self.block(Some(start), later);
        }
    }

    fn stop(self) -> (Recording, Vec<Vec<i32>>) {
        self.shared.stop.store(true, Ordering::Release);
        let list = self.writer.join().unwrap().unwrap();
        let folder = self.folder.path().join("one");
        assert_eq!(Recording::read(&folder).unwrap(), list);
        let files = files(&folder, &list);
        for file in &files {
            assert_eq!(file.len() as u64, list.frames, "files of one length");
        }
        (list, files)
    }
}

fn until(mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(10), "in vain");
        std::thread::sleep(NAP);
    }
}

fn files(folder: &Path, list: &Recording) -> Vec<Vec<i32>> {
    (list.channels.iter())
        .map(|channel| {
            let wav = hound::WavReader::open(folder.join(&channel.file)).unwrap();
            assert_eq!(u64::from(wav.spec().sample_rate), RATE);
            wav.into_samples().map(Result::unwrap).collect()
        })
        .collect()
}

fn every(from: u64, to: u64) -> impl Iterator<Item = u64> {
    (from..to).step_by(FRAMES)
}

/// Checks that every frame is the sample of its media time, or silence where a
/// hole of its channel is listed.
fn check(list: &Recording, files: &[Vec<i32>]) {
    for (channel, file) in files.iter().enumerate() {
        for (frame, &got) in (0..).zip(file) {
            let hole = (list.holes.iter()).any(|hole| {
                hole.channels.contains(&(channel + 1))
                    && (hole.frame..hole.frame + hole.frames).contains(&frame)
            });
            let stretch = (list.stretches.iter().rev())
                .find(|stretch| stretch.frame <= frame)
                .unwrap();
            let want = sample(channel, stretch.media + (frame - stretch.frame));
            assert_eq!(
                got,
                if hole { 0 } else { want },
                "channel {channel}, frame {frame}, {list:?}"
            );
        }
    }
}

#[test]
fn a_skipped_block_is_silence_and_all_files_keep_one_time_line() {
    let mut rig = Rig::new(2, None);
    rig.blocks(every(5000, 5100), &[0, 0]);
    rig.blocks(every(5130, 5200), &[0, 0]);
    let (list, files) = rig.stop();
    assert_eq!((list.frames, list.ended), (200, Some(End::Stopped)));
    assert_eq!(
        list.stretches,
        [Stretch {
            frame: 0,
            media: 5000
        }]
    );
    assert_eq!(
        list.holes,
        [Hole {
            frame: 100,
            frames: 30,
            lost: 30,
            why: Why::Skipped,
            channels: vec![1, 2]
        }]
    );
    check(&list, &files);
    assert_eq!(files[1][130], sample(1, 5130));
}

#[test]
fn a_source_that_comes_later_stands_where_its_stamps_say() {
    let mut rig = Rig::new(2, None);
    // The second source turns out to be a slow one after some blocks, and a
    // fast one again later.
    rig.blocks(every(5000, 5100), &[0, 0]);
    rig.blocks(every(5100, 5300), &[0, 40]);
    rig.blocks(every(5300, 5400), &[0, 0]);
    rig.blocks(every(5400, 5500), &[0, 20]);
    let (list, files) = rig.stop();
    assert_eq!(list.frames, 500);
    let hole = |frame, frames, why| Hole {
        frame,
        frames,
        lost: frames,
        why,
        channels: vec![2],
    };
    assert_eq!(
        list.holes,
        [hole(260, 40, Why::Network), hole(480, 20, Why::End)]
    );
    check(&list, &files);
}

#[test]
fn a_clock_that_was_away_and_one_that_jumps_are_told_apart() {
    let mut rig = Rig::new(1, None);
    rig.block(None, &[0]);
    rig.blocks(every(5000, 5100), &[0]);
    rig.block(None, &[0]);
    rig.blocks(every(5150, 5200), &[0]);
    // Back by a little, then far ahead.
    rig.blocks(every(5180, 5280), &[0]);
    let far = 1_000_000;
    rig.blocks(every(far, far + 100), &[0]);
    let (list, files) = rig.stop();
    assert_eq!(list.frames, 400);
    let stretch = |frame, media| Stretch { frame, media };
    assert_eq!(
        list.stretches,
        [stretch(0, 5000), stretch(200, 5180), stretch(300, far)]
    );
    assert_eq!(list.holes.len(), 1);
    assert_eq!(
        (list.holes[0].frame, list.holes[0].frames, list.holes[0].why),
        (100, 50, Why::Clock)
    );
    check(&list, &files);
}

#[test]
fn a_full_ring_loses_blocks_but_not_the_time_line() {
    let folder = tempfile::tempdir().unwrap();
    let shared = Arc::new(Shared::default());
    let writer = Writer::create(
        &section(1),
        &plan(folder.path()),
        Arc::clone(&shared),
        Box::new(|| Ok(u64::MAX)),
    )
    .unwrap();
    let arrivals = Arrivals::new(1);
    let (tap, taps) = ring(1, RATE as u32, FRAMES, arrivals.clone());
    // Nobody empties the ring: it holds four seconds.
    let mut rig = Rig {
        folder,
        tap,
        arrivals,
        shared,
        free: Arc::default(),
        writer: std::thread::spawn(|| Err(RecordError::Writer)),
    };
    rig.blocks(every(0, 5000), &[0]);
    rig.writer = std::thread::spawn(move || writer.run(taps));
    until(|| lock(&rig.shared.progress).frames > 0);
    rig.blocks(every(5000, 5100), &[0]);
    let (list, files) = rig.stop();
    assert_eq!(list.frames, 5100);
    assert_eq!(
        list.holes,
        [Hole {
            frame: 4000,
            frames: 1000,
            lost: 1000,
            why: Why::Ring,
            channels: vec![1]
        }]
    );
    assert_eq!(list.channels[0].lost, 1000);
    check(&list, &files);
}

#[test]
fn it_ends_by_itself_at_the_frame_asked_for() {
    let mut rig = Rig::new(2, Some(123));
    rig.blocks(every(5000, 5200), &[0, 30]);
    until(|| rig.writer.is_finished());
    let (list, files) = rig.stop();
    assert_eq!((list.frames, list.ended), (123, Some(End::Length)));
    assert_eq!(list.holes, []);
    check(&list, &files);
}

#[test]
fn what_is_on_the_disk_can_be_read_while_it_still_records() {
    let begun = Instant::now();
    let mut rig = Rig::new(1, None);
    rig.blocks(every(5000, 6000), &[0]);
    until(|| lock(&rig.shared.progress).frames > 0);
    // The files are looked after now and then, not all the time.
    assert!(begun.elapsed() >= CARE);
    // As a killed recorder would leave it: copied, never closed.
    let running = rig.folder.path().join("one");
    let copy = rig.folder.path().join("copy");
    std::fs::create_dir(&copy).unwrap();
    for file in std::fs::read_dir(&running).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
    }
    let list = Recording::read(&copy).unwrap();
    assert_eq!((list.frames, list.ended), (1000, None));
    let files = files(&copy, &list);
    assert_eq!(files[0].len(), 1000);
    check(&list, &files);
    rig.stop();
}

#[test]
fn a_list_that_somebody_holds_is_finished_a_little_later() {
    let mut rig = Rig::new(1, None);
    rig.blocks(every(5000, 5100), &[0]);
    // What cannot be replaced: a folder in its place.
    let list = rig.folder.path().join("one").join(LIST);
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    rig.shared.stop.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(250));
    assert!(!rig.writer.is_finished());
    std::fs::remove_dir(&list).unwrap();
    let (list, files) = rig.stop();
    assert_eq!((list.frames, list.ended), (100, Some(End::Stopped)));
    check(&list, &files);
}

#[test]
fn a_list_that_cannot_be_finished_is_told_and_the_sound_is_whole() {
    let mut rig = Rig::new(1, None);
    rig.blocks(every(5000, 5100), &[0]);
    let list = rig.folder.path().join("one").join(LIST);
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    rig.shared.stop.store(true, Ordering::Release);
    match rig.writer.join().unwrap() {
        Err(RecordError::File { path, .. }) => assert_eq!(path, list),
        other => panic!("{other:?}"),
    }
    let sound = rig.folder.path().join("one").join("01 In 1.wav");
    assert_eq!(hound::WavReader::open(sound).unwrap().duration(), 100);
}

#[test]
fn it_stops_before_the_disk_is_full() {
    let mut rig = Rig::new(1, None);
    rig.blocks(every(5000, 5100), &[0]);
    // The bytes kept free, and ten seconds of sound.
    rig.free.store(1000 + 10 * 3 * RATE - 1, Ordering::Relaxed);
    until(|| rig.writer.is_finished());
    let (list, files) = rig.stop();
    assert_eq!((list.frames, list.ended), (100, Some(End::Disk)));
    check(&list, &files);
}

#[test]
fn it_does_not_start_without_the_room_it_needs() {
    let folder = tempfile::tempdir().unwrap();
    let plan = Plan {
        frames: Some(5000),
        ..plan(folder.path())
    };
    let needed = 1000 + 2 * 3 * (10 * RATE + 5000);
    let create = |free: u64| {
        Writer::create(
            &section(2),
            &plan,
            Arc::default(),
            Box::new(move || Ok(free)),
        )
    };
    match create(needed - 1).map(|_| ()) {
        Err(RecordError::Disk { free, needed: told }) => {
            assert_eq!((free, told), (needed - 1, needed));
        }
        other => panic!("{other:?}"),
    }
    assert!(!plan.folder.exists(), "nothing is left behind");
    create(needed).map(|_| ()).unwrap();

    // More than any disk has is to stay free.
    let all = Plan {
        folder: folder.path().join("two"),
        keep_free: u64::MAX,
        frames: None,
    };
    let refused = Writer::create(&section(2), &all, Arc::default(), Box::new(|| Ok(1 << 50)));
    assert!(matches!(refused.map(|_| ()), Err(RecordError::Disk { .. })));
}

#[test]
fn what_cannot_be_recorded_is_refused_before_anything_is_made() {
    let folder = tempfile::tempdir().unwrap();
    let mut sends = section(1);
    sends.transmit.push(crate::site::Transmit {
        label: "Out".into(),
    });
    let refused = Recorder::start(&sends, &plan(folder.path())).map(|_| ());
    assert!(matches!(refused, Err(RecordError::Transmits)));

    let mut section = section(1);
    section.rate = 96_000;
    let long = Plan {
        frames: Some(LONGEST + 1),
        ..plan(folder.path())
    };
    let refused = Recorder::start(&section, &long).map(|_| ()).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a WAV file holds 4:08:33 at this rate, not more"
    );

    // What just fits is made; a folder that is there is somebody else's.
    let fits = Plan {
        frames: Some(LONGEST),
        ..plan(folder.path())
    };
    let create = || Writer::create(&section, &fits, Arc::default(), Box::new(|| Ok(u64::MAX)));
    create().map(|_| ()).unwrap();
    assert!(matches!(
        create().map(|_| ()),
        Err(RecordError::File { .. })
    ));
}
