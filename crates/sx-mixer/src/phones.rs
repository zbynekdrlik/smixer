//! What the operator's headphones get, for whoever listens away from this
//! computer. A thread of its own takes the sound from the mixer, and only while
//! somebody wants it; nobody waits for a slow listener.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use iem_engine_proto::media::stream::ENGINEER_LISTEN;
use iem_engine_proto::{MediaHeader, write_media};
use sx_engine::Ears;
use web_listen::frames::Framer;
use web_listen::{FRAME, SIDES};

/// Between two looks at the sound; it comes in frames of 20 ms.
const LOOK: Duration = Duration::from_millis(10);
/// The same while nobody listens.
const REST: Duration = Duration::from_millis(100);
/// Frames that wait for a listener: half a second. With more it is let go.
const WAITING: usize = 25;

type Frame = Arc<[u8]>;

/// Everyone who listens. They stay when the mixer is switched off and on.
#[derive(Clone, Default)]
pub struct Phones(Arc<Mutex<Vec<SyncSender<Frame>>>>);

impl Phones {
    /// The frames from now on, as they go over the wire. It ends when they are
    /// not taken in time.
    #[must_use]
    pub fn listen(&self) -> Receiver<Frame> {
        let (to, frames) = sync_channel(WAITING);
        self.all().push(to);
        frames
    }

    fn all(&self) -> MutexGuard<'_, Vec<SyncSender<Frame>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether somebody listens.
    fn is_wanted(&self) -> bool {
        !self.all().is_empty()
    }

    pub(crate) fn give(&self, frame: &Frame) {
        // Without room it is too slow, or gone.
        self.all()
            .retain(|to| to.try_send(Arc::clone(frame)).is_ok());
    }

    /// Has `ears` hear for everyone here, until what it gives is dropped.
    /// Without it nobody hears anything, and the mixer runs as well.
    pub(crate) fn start(&self, ears: Ears) -> Option<Hearing> {
        let phones = self.clone();
        let end = Arc::new(AtomicBool::new(false));
        let ended = Arc::clone(&end);
        let started = (std::thread::Builder::new().name("sx-phones".into()))
            .spawn(move || phones.run(ears, &ended));
        let thread = started.inspect_err(|error| {
            tracing::error!(%error, "nobody can listen to the headphones from elsewhere");
        });
        Some(Hearing {
            end,
            thread: Some(thread.ok()?),
        })
    }

    fn run(&self, mut ears: Ears, end: &AtomicBool) {
        let mut wire = match Wire::new(ears.rate()) {
            Ok(wire) => wire,
            Err(error) => {
                tracing::error!(error, "nobody can listen to the headphones from elsewhere");
                return;
            }
        };
        let mut is_open = false;
        while !end.load(Ordering::Relaxed) {
            let wanted = self.is_wanted();
            if wanted && !is_open {
                wire.framer.begin_again();
                ears.open();
            } else if is_open && !wanted {
                ears.close();
                tracing::info!(
                    lost = ears.lost(),
                    "nobody listens to the headphones any more"
                );
            }
            is_open = wanted;
            if !wanted {
                std::thread::sleep(REST);
                continue;
            }
            ears.take(|sound| {
                if let Err(error) = wire.take(sound, |frame| self.give(&frame)) {
                    tracing::error!(error, "a piece of the headphones is lost");
                }
            });
            std::thread::sleep(LOOK);
        }
    }
}

/// Makes frames for the wire of the sound.
struct Wire {
    framer: Framer,
    seq: u64,
}

impl Wire {
    fn new(rate: u32) -> Result<Self, String> {
        let framer = Framer::new(rate).map_err(|error| error.to_string())?;
        Ok(Self { framer, seq: 0 })
    }

    fn take(&mut self, sound: &[f32], mut each: impl FnMut(Frame)) -> Result<(), String> {
        let mut written = Ok(());
        let framed = self.framer.take(sound, |frame| {
            let header = MediaHeader {
                stream: ENGINEER_LISTEN,
                channels: SIDES as u8,
                seq: self.seq,
                frames: FRAME as u16,
            };
            self.seq += 1;
            let mut bytes = Vec::new();
            match write_media(&mut bytes, &header, frame) {
                Ok(()) => each(bytes.into()),
                Err(error) => written = Err(error),
            }
        });
        framed.map_err(|error| error.to_string())?;
        written.map_err(|error: io::Error| error.to_string())
    }
}

/// The thread that hears. Dropped, it ends.
pub(crate) struct Hearing {
    end: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Hearing {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
        if self.thread.take().is_some_and(|it| it.join().is_err()) {
            tracing::error!("the thread of the headphones broke off");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use dstack_audio_io::{Block, Process};
    use iem_engine_proto::read_media;
    use sx_engine::{Control, Engine, Listen, Site, State, Surroundings, build};

    use super::*;

    const SITE: &str = r#"
        rate = 96000
        total_ms = 100.0
        [[submaster]]
        id = "all"
        name = "All"
        [[strip]]
        id = "voice"
        name = "Voice"
        submaster = "all"
        [[strip.source]]
        id = "cable"
        name = "Cable"
        channels = ["Voice"]
    "#;

    fn mixer() -> (Engine, Control) {
        let site: Site = toml::from_str(SITE).unwrap();
        let on = Surroundings {
            inputs: &["Voice".into()],
            block: 960,
            receive: 0,
            send: 0,
        };
        let none = &mut |_: &_, _: &_| Err("there are no plug-ins".into());
        let state = State::default();
        let (engine, mut control, _) = build(&site, &state, on, none).unwrap();
        control.listen(Listen::Strip("voice".into())).unwrap();
        (engine, control)
    }

    /// Computes 10 ms of a sound as strong as `level`.
    fn play(engine: &mut Engine, level: f64) {
        let mut output = [0.0; 4 * 960];
        engine.process(&mut Block::new(960, &[level; 960], &mut output));
    }

    /// Plays until `frames` give one for which `is` holds.
    fn wait(
        engine: &mut Engine,
        frames: &Receiver<Frame>,
        level: f64,
        is: impl Fn(f32) -> bool,
    ) -> MediaHeader {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(30) {
            play(engine, level);
            std::thread::sleep(LOOK);
            while let Ok(frame) = frames.try_recv() {
                let mut sound = Vec::new();
                let header = read_media(&mut &frame[..], &mut sound).unwrap();
                if sound.iter().all(|x| is(*x)) {
                    return header;
                }
            }
        }
        panic!("waited in vain");
    }

    #[test]
    fn whoever_listens_hears_the_mixer_until_it_is_switched_off() {
        let phones = Phones::default();
        let (mut engine, mut control) = mixer();
        let hearing = phones.start(control.take_ears().unwrap()).unwrap();
        for _ in 0..20 {
            play(&mut engine, 0.5);
        }
        std::thread::sleep(3 * REST);
        let near = |level: f32| move |x: f32| (x - level).abs() < 1e-3;
        let first = phones.listen();
        // Of what was before nothing is heard.
        wait(&mut engine, &first, 0.25, near(0.25));
        // Nobody listens for a while, and then somebody again.
        drop(first);
        let begun = Instant::now();
        while phones.is_wanted() {
            assert!(begun.elapsed() < Duration::from_secs(30));
            play(&mut engine, 0.25);
            std::thread::sleep(LOOK);
        }
        std::thread::sleep(3 * REST);
        let second = phones.listen();
        wait(&mut engine, &second, 0.125, near(0.125));

        // Switched off and on again, it is heard without another word.
        drop(hearing);
        while second.try_recv().is_ok() {}
        (0..10).for_each(|_| play(&mut engine, 0.125));
        assert!(second.recv_timeout(10 * LOOK).is_err());
        let (mut engine, mut control) = mixer();
        let _hearing = phones.start(control.take_ears().unwrap()).unwrap();
        wait(&mut engine, &second, 0.375, near(0.375));
    }

    #[test]
    fn a_second_of_sound_is_told_in_frames_that_are_counted() {
        let mut wire = Wire::new(96_000).unwrap();
        let mut frames = Vec::new();
        for _ in 0..10 {
            wire.take(&[0.25; 2 * 9_600], |frame| frames.push(frame))
                .unwrap();
        }
        assert!((48..=50).contains(&frames.len()), "{}", frames.len());
        for (seq, frame) in frames.iter().enumerate() {
            let mut sound = Vec::new();
            let header = read_media(&mut &frame[..], &mut sound).unwrap();
            let expected = MediaHeader {
                stream: ENGINEER_LISTEN,
                channels: 2,
                seq: seq as u64,
                frames: 960,
            };
            assert_eq!(header, expected);
            // The filter comes in first.
            if seq > 0 {
                assert!(sound.iter().all(|x| (x - 0.25).abs() < 1e-3), "{seq}");
            }
        }
    }

    #[test]
    fn who_does_not_take_the_frames_is_let_go_and_the_others_hear_on() {
        let phones = Phones::default();
        assert!(!phones.is_wanted());
        let (slow, quick) = (phones.listen(), phones.listen());
        let frame: Frame = Arc::from([1, 2, 3]);
        for _ in 0..=WAITING {
            phones.give(&frame);
            let heard = quick.recv_timeout(Duration::from_secs(10));
            assert_eq!(heard.unwrap(), frame);
        }
        assert_eq!(slow.iter().count(), WAITING);
        assert!(phones.is_wanted());
        drop(quick);
        phones.give(&frame);
        assert!(!phones.is_wanted());
    }
}
