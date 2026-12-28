//! A chain in step with the sound: the half that lives in the sound thread, and
//! how the two halves are made.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use astack_core::Insert;
use plughost::ChainCanceller;

use crate::chain::{HostError, Plugin};
use crate::cover::Cover;
use crate::gain::Gain;
use crate::gather::{Gather, Quantum, Single, is_sound, to_single};
use crate::here::{self, Pace};
use crate::keeper::{ANSWERS, Keeper};
use crate::rack;
use crate::room::Room;
use crate::way::{Answer, Came, Shared, Since, Way};

/// Frames handed to the plug-ins at once, unless there is a reason for another
/// number.
pub const QUANTUM: usize = 1024;

/// How many quanta ahead of its time the sound is handed over. A plug-in that
/// takes longer than usual is not heard as long as it is done within these.
pub(crate) const AHEAD: usize = 3;

/// What a chain adds to the plug-ins' own delay: a quantum has to be full
/// before it is handed over, and is heard [`AHEAD`] quanta after that.
pub(crate) const fn added(quantum: usize) -> usize {
    (1 + AHEAD) * quantum
}

/// Plug-ins in a row in a process of their own, in step with the sound: the half
/// that the sound runs through. It never waits for them. Sound that is not
/// there in time, because a plug-in is slow, hangs or took its process down, is
/// replaced by the dry sound from the same place in time.
///
/// The other half, the [`Keeper`], looks after the process. Without it the dry
/// sound is heard.
///
/// Give this half back to a thread other than the sound's to drop it: that
/// frees memory.
pub struct LiveChain {
    gather: Gather,
    player: Player,
}

/// How a chain is given its sound, and where it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    /// Frames a second.
    pub rate: u32,
    /// The plug-ins are handed the sound in pieces of so many frames
    /// ([`QUANTUM`](crate::QUANTUM)). The blocks given to
    /// [`process`](Insert::process) should not be longer than that: the plug-ins
    /// would get several quanta at once and have less time for each.
    pub quantum: usize,
    /// Which one it is, from 0, and of how many. The processes of chains that
    /// begin with the same block then do not all begin to compute at once. One
    /// that begins later has its turn at some other moment. The delay is the
    /// same for all of them.
    pub turn: (usize, usize),
    /// Where the process runs, also after a new start.
    pub room: Room,
    /// Environment variables for it, besides those of this process.
    pub variables: Vec<(OsString, OsString)>,
    /// Whose process it is.
    pub home: Home,
}

/// Where the plug-ins of a chain are at home. The delay and what is heard are
/// the same.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Home {
    /// In a process of this program's, which has to be for the system the
    /// plug-ins are made for.
    #[default]
    Here,
    /// In a program that this command starts, with nothing else to do: one that
    /// calls [`run_if_helper`](crate::run_if_helper). On Linux with plug-ins made
    /// for Windows that is Wine, with the Windows one. A rack that ends is
    /// started again.
    Rack(Vec<OsString>),
}

impl LiveChain {
    /// Starts a process with `plugins` in it, stereo. `application` is the
    /// executable that calls [`run_if_helper`](crate::run_if_helper); a rack has
    /// its own.
    ///
    /// # Errors
    ///
    /// As [`Chain::open`](crate::Chain::open), for plug-ins that delay the
    /// sound by more than a second, and when a rack does not start.
    ///
    /// # Panics
    ///
    /// Without such a [`turn`](Setting::turn).
    pub fn open(
        application: &Path,
        plugins: &[Plugin],
        setting: &Setting,
    ) -> Result<(Self, Keeper), HostError> {
        let &Setting {
            rate,
            quantum,
            turn: (place, of),
            ref home,
            ..
        } = setting;
        let mut gather = Gather::new(quantum);
        gather.take_turn(place, of);
        let (way, keeper) = match home {
            Home::Here => {
                let (pace, nobody) = (Pace::Live, ChainCanceller::new());
                let (way, keeper) =
                    here::open(application, plugins, setting, pace, ANSWERS, &nobody)?;
                (Way::Here(Box::new(way)), keeper)
            }
            Home::Rack(command) => {
                let (way, keeper) = rack::open(command, plugins, setting)?;
                (Way::Rack(way), keeper)
            }
        };
        let player = Player {
            way,
            shared: Arc::clone(&keeper.shared),
            cover: Cover::new(added(quantum) + rate as usize),
            gain: Gain::default(),
            rate: f64::from(rate),
            coming: [vec![0.0; quantum], vec![0.0; quantum]],
            played: [vec![0.0; quantum], vec![0.0; quantum]],
            latency: keeper.shared.latency.load(Ordering::Acquire),
            missed: false,
            wanted: true,
            heard: 0,
        };
        Ok((Self { gather, player }, keeper))
    }
}

impl Insert for LiveChain {
    fn latency(&self) -> usize {
        self.player.latency
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        let player = &mut self.player;
        self.gather
            .run(sound, |coming, heard| player.next(coming, heard));
    }

    fn heard_at(&mut self, time: u64) {
        self.player.heard = time;
    }

    /// The plug-ins are not started again, which would take them out for
    /// longer: what they still have from before is not heard.
    fn restart(&mut self) {
        let empty = self.gather.restart();
        self.player.cover.restart(empty);
    }
}

/// What happens to one quantum.
struct Player {
    way: Way,
    shared: Arc<Shared>,
    cover: Cover,
    gain: Gain,
    rate: f64,
    coming: Single,
    played: Single,
    latency: usize,
    /// The last quantum was not done in time.
    missed: bool,
    /// The plug-ins are wanted.
    wanted: bool,
    /// When what is played now is in the stream.
    heard: u64,
}

impl Player {
    /// Hands over the quantum that came in and says what is heard next.
    fn next(&mut self, coming: &Quantum, heard: &mut Quantum) {
        to_single(coming, &mut self.coming);
        let frames = heard[0].len();
        let answer = self.way.next(&self.coming, &mut self.played);
        let mut moved = false;
        if answer.settled {
            moved = answer.latency != self.latency;
            self.latency = answer.latency;
        }
        let there = self.there(answer, frames) && answer.settled && !moved;
        if let Some(wanted) = self.shared.on.due(self.heard) {
            self.wanted = wanted;
        }
        if self.wanted && !there {
            self.shared.dry.fetch_add(1, Ordering::Relaxed);
        }
        let plugins = there.then_some(&self.played);
        let energy = (self.cover).play(coming, plugins, self.wanted, self.latency, heard);
        let gain = self.gain.add(energy, frames, self.rate);
        let gain = gain.unwrap_or(f64::NAN).to_bits();
        self.shared.gain.store(gain, Ordering::Relaxed);
    }

    /// Whether `played` holds sound of the plug-ins that can be heard.
    fn there(&mut self, answer: Answer, frames: usize) -> bool {
        // plughost fades the quantum after a missed one in from its own
        // fallback, which is silence here.
        let faded = std::mem::replace(&mut self.missed, answer.came == Came::Late);
        match answer.came {
            Came::Sound => {
                let own = self.latency.saturating_sub(added(frames)) as u64;
                let is_filled = match answer.since {
                    Since::Opened | Since::Always => true,
                    Since::Again(quanta) => quanta.saturating_sub(1) * frames as u64 >= own,
                };
                is_filled && !faded && is_sound(&self.played)
            }
            Came::NotYet => answer.since == Since::Opened,
            Came::Late | Came::Nothing => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rack::{Counts, Link, ring};

    const FRAMES: usize = 4;

    /// The plug-ins announced another delay and started from the beginning, and
    /// the engine did not hear of it, because that very quantum came too late.
    /// They are not heard before their own delay has filled again: what is in it
    /// is silence.
    #[test]
    fn a_new_start_that_nobody_told_of_is_known_by_what_comes_after_it() {
        // Of ten quanta.
        let own = 10;
        let latency = added(FRAMES) + own * FRAMES;
        let (engine, rack) = ring(FRAMES);
        let shared = Arc::new(Shared::new(latency));
        let link = Link::new(engine, std::io::sink());
        let (far, _links) =
            crate::rack::Far::new(link, Arc::clone(&shared), Arc::new(Counts::default()));
        let mut player = Player {
            way: Way::Rack(far),
            shared: Arc::clone(&shared),
            cover: Cover::new(latency),
            gain: Gain::default(),
            rate: 96_000.0,
            coming: [vec![0.0; FRAMES], vec![0.0; FRAMES]],
            played: [vec![0.0; FRAMES], vec![0.0; FRAMES]],
            latency,
            missed: false,
            wanted: true,
            heard: 0,
        };
        let sound = |since| Answer {
            came: Came::Sound,
            since,
            settled: true,
            latency,
        };
        let loud = [vec![0.5; FRAMES], vec![0.5; FRAMES]];
        let quantum: Quantum = [vec![0.1; FRAMES], vec![0.1; FRAMES]];
        let mut heard = quantum.clone();
        // Whether each quantum was heard without the plug-ins.
        let mut is_dry = |answer: Option<(u64, Answer)>| {
            if let Some((number, answer)) = answer {
                rack.give(number, answer, &loud);
            }
            let before = shared.dry.load(Ordering::Relaxed);
            player.next(&quantum, &mut heard);
            shared.dry.load(Ordering::Relaxed) > before
        };
        let ahead = AHEAD as u64;
        (0..ahead).for_each(|_| assert!(!is_dry(None)));
        for number in 1..=20 {
            assert!(!is_dry(Some((number, sound(Since::Always)))));
        }
        // Number 21 says it, but comes too late.
        assert!(is_dry(None));
        for (number, since) in (22..).zip(1..=2 * own as u64) {
            let is_filled = since > own as u64;
            let dry = is_dry(Some((number, sound(Since::Again(since)))));
            assert_eq!(dry, !is_filled, "{since} quanta after the start");
        }
    }
}
