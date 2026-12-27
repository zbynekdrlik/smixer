//! A chain in step with the sound: the half that lives in the sound thread, and
//! how the two halves are made.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use astack_core::{Choice, Insert};
use plughost::{
    BlockContext, Events, FallbackReason, RealtimeConfig, RealtimeEndpoint, RealtimeOutput,
};

use crate::chain::{Chain, HostError, Plugin, Sound};
use crate::cover::Cover;
use crate::gain::Gain;
use crate::gather::{Gather, Quantum, Single, is_sound, to_single};
use crate::keeper::{self, Keeper};
use crate::room::Room;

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

/// What the two halves tell each other, without a lock.
pub(crate) struct Shared {
    /// The plug-ins are wanted; off, the dry sound is heard.
    pub(crate) on: Choice,
    /// The plug-ins do not run, or are about to start again: what comes from
    /// them does not belong to `latency`. Set before the start and taken back
    /// when `latency` is that of the new start.
    pub(crate) unsettled: AtomicBool,
    /// The way through the whole chain, in frames.
    pub(crate) latency: AtomicUsize,
    /// Quanta heard without the plug-ins although they were wanted.
    pub(crate) dry: AtomicU64,
    /// How much stronger the sound comes out than it went in, in dB, as the bits
    /// of the number; none in silence.
    pub(crate) gain: AtomicU64,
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
}

impl LiveChain {
    /// Starts a process with `plugins` in it, stereo. `application` is the
    /// executable that calls [`run_if_helper`](crate::run_if_helper).
    ///
    /// # Errors
    ///
    /// As [`Chain::open`](crate::Chain::open), and for plug-ins that delay the
    /// sound by more than a second.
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
            ref room,
            ref variables,
        } = setting;
        let mut gather = Gather::new(quantum);
        gather.take_turn(place, of);
        let sound = Sound {
            rate,
            block: quantum,
            live: true,
        };
        let mut chain = Chain::start(
            application,
            plugins,
            sound,
            &keeper::timeouts(),
            room,
            variables,
        )?;
        let snapshot = chain.inner.snapshot()?.slots;
        // The dry sound is ours, not plughost's `Fallback::Dry`: plughost plays
        // the plug-ins as soon as they run again, when their own delays are
        // still empty, and that is silence (#4).
        let config = RealtimeConfig::new(quantum).with_latency(AHEAD);
        let endpoint = chain.inner.realtime_endpoint(&config)?;
        let latency = chain.inner.start_realtime()? as usize + quantum;
        let longest = added(quantum) + rate as usize;
        if latency > longest {
            return Err(HostError::TooLong { frames: latency });
        }
        let shared = Arc::new(Shared {
            on: Choice::default(),
            unsettled: AtomicBool::new(false),
            latency: AtomicUsize::new(latency),
            dry: AtomicU64::new(0),
            gain: AtomicU64::new(f64::NAN.to_bits()),
        });
        shared.on.set(true, 0);
        let player = Player {
            endpoint,
            shared: Arc::clone(&shared),
            cover: Cover::new(longest),
            gain: Gain::default(),
            rate: f64::from(rate),
            coming: [vec![0.0; quantum], vec![0.0; quantum]],
            played: [vec![0.0; quantum], vec![0.0; quantum]],
            events: Events::new(),
            produced: Events::for_block(),
            latency,
            since: Since::Opened,
            missed: false,
            wanted: true,
            heard: 0,
        };
        let keeper = Keeper::start(chain, snapshot, shared, longest)?;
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
    endpoint: RealtimeEndpoint,
    shared: Arc<Shared>,
    cover: Cover,
    gain: Gain,
    rate: f64,
    coming: Single,
    played: Single,
    events: Events,
    produced: Events,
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
        let [left, right] = &mut self.played;
        let outcome = self.endpoint.process_audio_f32(
            &BlockContext::new(frames),
            &[&self.coming[0], &self.coming[1]],
            &mut [left, right],
            &[],
            &self.events,
            &mut self.produced,
        );
        // Asked after the endpoint, which follows a new start by itself: the
        // keeper raised `unsettled` before that start, so sound of it is never
        // taken for sound of the old one.
        let settled = !self.shared.unsettled.load(Ordering::Acquire);
        let mut moved = false;
        if settled {
            let latency = self.shared.latency.load(Ordering::Acquire);
            moved = latency != self.latency;
            self.latency = latency;
        }
        let there = self.there(&outcome, frames) && settled && !moved;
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
    fn there(&mut self, outcome: &Result<RealtimeOutput, plughost::Error>, frames: usize) -> bool {
        let own = self.latency.saturating_sub(added(frames));
        // plughost fades the quantum after a missed one in from its own
        // fallback, which is silence here.
        let faded = std::mem::take(&mut self.missed);
        match outcome {
            Ok(RealtimeOutput::Processed) => {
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
            Ok(RealtimeOutput::Fallback(FallbackReason::Priming))
                if matches!(self.since, Since::Opened) =>
            {
                true
            }
            // The plug-ins get this quantum, only later than they should.
            Ok(RealtimeOutput::Fallback(FallbackReason::Missed)) => {
                self.missed = true;
                match &mut self.since {
                    Since::Again(quanta) => *quanta += 1,
                    since => *since = Since::Always,
                }
                false
            }
            // They get nothing until they are started again.
            _ => {
                self.since = Since::Again(0);
                false
            }
        }
    }
}
