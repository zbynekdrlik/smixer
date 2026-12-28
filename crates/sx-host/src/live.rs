//! A chain in step with the sound: the half that lives in the sound thread, and
//! how the two halves are made.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use astack_core::Insert;

use crate::chain::{HostError, Plugin};
use crate::cover::Cover;
use crate::gain::Gain;
use crate::gather::{Gather, Quantum, Single, is_sound, to_single};
use crate::here::{self, Pace};
use crate::keeper::Keeper;
use crate::rack;
use crate::room::Room;
use crate::way::{Came, Shared, Way};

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

/// How long a plug-in in a process of this one's may take for an answer.
const PATIENCE: Duration = Duration::from_secs(10);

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
                let (way, keeper) =
                    here::open(application, plugins, setting, Pace::Live, PATIENCE)?;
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
            since: Since::Opened,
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

/// How long the plug-ins have been getting the sound.
#[derive(Clone, Copy)]
enum Since {
    /// From the first quantum on, and nothing has come back yet: before the
    /// first sound there is silence, and no dry sound either.
    Opened,
    /// From the first quantum on.
    Always,
    /// So many quanta, since they were started again. Their own delays are full
    /// of silence until as much sound has gone in.
    Again(usize),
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
    since: Since,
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
        let there = self.there(answer.came, frames) && answer.settled && !moved;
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
    fn there(&mut self, came: Came, frames: usize) -> bool {
        let own = self.latency.saturating_sub(added(frames));
        // plughost fades the quantum after a missed one in from its own
        // fallback, which is silence here.
        let faded = std::mem::take(&mut self.missed);
        match came {
            Came::Sound => {
                let filled = match &mut self.since {
                    Since::Opened => {
                        self.since = Since::Always;
                        true
                    }
                    Since::Always => true,
                    Since::Again(quanta) => {
                        *quanta += 1;
                        (*quanta - 1) * frames >= own
                    }
                };
                filled && !faded && is_sound(&self.played)
            }
            Came::NotYet if matches!(self.since, Since::Opened) => true,
            // The plug-ins get this quantum, only later than they should.
            Came::Late => {
                self.missed = true;
                match &mut self.since {
                    Since::Again(quanta) => *quanta += 1,
                    since => *since = Since::Always,
                }
                false
            }
            // They get nothing until they are started again.
            Came::NotYet | Came::Nothing => {
                self.since = Since::Again(0);
                false
            }
        }
    }
}
