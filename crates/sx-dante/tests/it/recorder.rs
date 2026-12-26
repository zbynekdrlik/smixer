//! Recordings of coded channels: every frame of every file has to say that it
//! is where it belongs.

use std::path::Path;

use sx_dante::record::{End, Plan, Recorder, Recording, Why};
use sx_dante::{Device, Section};

use crate::{RATE, code, hold, sender, site, unique, until};

/// A recording's frames, looked at one by one.
pub struct Checked {
    /// Per channel, the frames whose sample says the media time at which the
    /// list puts it.
    pub right: Vec<Vec<u64>>,
    /// The frames of silence outside the listed holes. A sender that lost a
    /// block for want of a CPU has sent silence.
    pub unlisted: u64,
}

impl Checked {
    pub fn counts(&self) -> Vec<u64> {
        self.right.iter().map(|right| right.len() as u64).collect()
    }
}

/// Looks at every frame of a recording: each is right or silence.
pub fn check(folder: &Path, list: &Recording) -> Checked {
    let mut unlisted = 0;
    let right = (1..)
        .zip(&list.channels)
        .map(|(number, channel)| {
            let wav = hound::WavReader::open(folder.join(&channel.file)).unwrap();
            assert!(u64::from(wav.duration()) >= list.frames);
            let mut right = Vec::new();
            for (frame, sample) in (0..list.frames).zip(wav.into_samples::<i32>()) {
                let sample = sample.unwrap();
                let stretch = (list.stretches.iter().rev())
                    .find(|stretch| stretch.frame <= frame)
                    .unwrap();
                if sample == code(stretch.media + (frame - stretch.frame)) {
                    right.push(frame);
                    continue;
                }
                assert_eq!(sample, 0, "`{}`, frame {frame}", channel.label);
                let listed = (list.holes.iter()).any(|hole| {
                    hole.channels.contains(&number)
                        && (hole.frame..hole.frame + hole.frames).contains(&frame)
                });
                unlisted += u64::from(!listed);
            }
            right
        })
        .collect();
    Checked { right, unlisted }
}

/// The list of the running recording in `folder` as the recorder brought it up
/// to date last, and per channel the frames so far that are no hole. On a
/// loaded computer a second of recording is less than a second of sound: the
/// tests wait for the sound.
pub fn sound(folder: &Path) -> (u64, Vec<u64>) {
    let Ok(list) = Recording::read(folder) else {
        return (0, vec![0]);
    };
    // `frames` is the shortest file's length so far. A longer one may have lost
    // more than that by now.
    let sound = (list.channels.iter()).map(|channel| list.frames.saturating_sub(channel.lost));
    (list.frames, sound.collect())
}

/// The blocks a sender lost or began anew after: only then may it have sent
/// silence.
fn faults(sender: &Device) -> u64 {
    let blocks = sender.status().blocks;
    blocks.lost + blocks.restarts
}

pub fn recorder(folder: &Path, sources: &[String], latency: &str) -> Recorder {
    let text = site(&unique("recorder"), latency, sources, &[]);
    let plan = Plan {
        folder: folder.join("one"),
        frames: None,
        keep_free: 0,
    };
    Recorder::start(&Section::parse(&text, folder).unwrap(), &plan).unwrap()
}

fn receiving(recorder: &Recorder) -> Vec<bool> {
    let status = recorder.status().0;
    status.receive.iter().map(|c| c.receiving).collect()
}

#[test]
fn every_sample_arrives_bit_for_bit_at_its_media_time() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (near, far) = (unique("near"), unique("far"));
    let near_device = sender(folder.path(), &near, "");
    // Its latency is above the recorder's: it is read later than the others,
    // and has to stand beside them all the same.
    let far_device = sender(folder.path(), &far, "receive_buffer_ns = 40_000_000");
    let before = faults(&near_device) + faults(&far_device);
    let sources = [format!("A@{near}"), format!("A@{far}"), format!("B@{near}")];
    let latency = "receive_buffer_ns = 12_000_000\nwork_margin_ns = 40_000_000";
    let recorder = recorder(folder.path(), &sources, latency);
    let one = folder.path().join("one");
    until("two seconds of every channel", || {
        sound(&one).1.iter().all(|sound| *sound > 2 * RATE)
    });
    let network = recorder.status().0.network.unwrap();
    println!("{network:?}");
    assert!(network.later[1] > 0 && network.later[0] == 0);
    let list = recorder.stop().unwrap();
    let silent = faults(&near_device) + faults(&far_device) > before;
    let checked = check(&one, &list);
    let right = checked.counts();
    println!("{:?}", list.holes);
    println!(
        "{right:?} frames right, {} of silence not listed",
        checked.unlisted
    );
    assert!(right.iter().all(|right| *right > RATE), "{right:?}");
    assert!(checked.unlisted == 0 || silent, "silence that nobody sent");
    assert_eq!(list.ended, Some(End::Stopped));
}

#[test]
fn a_source_that_goes_away_leaves_a_hole_and_comes_back_in_time() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (stays, goes) = (unique("stays"), unique("goes"));
    let stays_device = sender(folder.path(), &stays, "");
    let goes_device = sender(folder.path(), &goes, "");
    let sources = [format!("A@{stays}"), format!("A@{goes}")];
    let recorder = recorder(folder.path(), &sources, "");
    let one = folder.path().join("one");
    until("a second of both", || {
        sound(&one).1.iter().all(|sound| *sound > RATE)
    });
    goes_device.stop().unwrap();
    until("the one is told gone", || !receiving(&recorder)[1]);
    let (told, _) = sound(&one);
    until("the list is newer than that", || sound(&one).0 > told);
    let before = sound(&one).1[1];
    let back = sender(folder.path(), &goes, "");
    until("a second of it after its return", || {
        sound(&one).1[1] > before + RATE
    });
    assert!(receiving(&recorder)[1], "it is told back");
    let list = recorder.stop().unwrap();
    println!("{:?}", list.holes);
    let right = &check(&one, &list).right[1];
    // While it was away nothing is right; what came after is, at its place.
    let (last, next) = (right.windows(2).map(|two| (two[0], two[1])))
        .max_by_key(|(last, next)| next - last)
        .unwrap();
    assert!(next - last > RATE / 10, "{last} to {next}");
    let after = right.iter().filter(|frame| **frame >= next).count() as u64;
    assert!(after > RATE / 2, "{after} frames after its return");
    let away = (list.holes.iter())
        .filter(|hole| hole.channels.contains(&2) && hole.why == Why::Network)
        .any(|hole| hole.frame < next && hole.frame + hole.frames > last);
    assert!(away, "it is listed: {last} to {next}");
    drop((stays_device, back));
}
