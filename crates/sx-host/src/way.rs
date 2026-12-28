//! The way of the sound to the plug-ins and back, wherever they are at home.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use astack_core::Choice;

use crate::gather::Single;
use crate::here::Here;
use crate::rack::Far;

/// What a quantum that is handed over brings back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Came {
    /// The sound of the plug-ins.
    Sound,
    /// Nothing that counts: the plug-ins have just been started, and there can be
    /// no sound yet.
    NotYet,
    /// Nothing in time. The plug-ins get the quantum, only later than they
    /// should.
    Late,
    /// Nothing, and the plug-ins do not get the quantum: they are not there, or
    /// it was lost on the way.
    Nothing,
}

/// How long the plug-ins have been getting the sound without a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Since {
    /// From the first quantum on, and nothing has come back yet: before the
    /// first sound there is silence, and no dry sound either.
    Opened,
    /// From the first quantum on.
    Always,
    /// So many quanta, since they were started again or one was lost. Their own
    /// delays are full of something else until as much sound has gone in.
    Again(u64),
}

impl Since {
    /// Counts one more quantum, of which this came.
    pub(crate) fn count(&mut self, came: Came) {
        *self = match (came, *self) {
            (Came::NotYet, Self::Opened) => Self::Opened,
            // They get nothing until they are started again.
            (Came::NotYet | Came::Nothing, _) => Self::Again(0),
            (Came::Sound | Came::Late, Self::Again(quanta)) => Self::Again(quanta + 1),
            (Came::Sound | Came::Late, _) => Self::Always,
        };
    }
}

/// What came back, and what is to be known of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) came: Came,
    /// Up to this quantum. Whoever did not hear of the ones before it knows by
    /// this what the plug-ins have inside.
    pub(crate) since: Since,
    /// It has the delay that is told here. Otherwise the plug-ins start again
    /// just now.
    pub(crate) settled: bool,
    /// The way through the whole chain, in frames.
    pub(crate) latency: usize,
}

/// What the two halves of a chain tell each other, without a lock.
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

impl Shared {
    /// Of plug-ins that run and are wanted.
    pub(crate) fn new(latency: usize) -> Self {
        let on = Choice::default();
        on.set(true, 0);
        Self {
            on,
            unsettled: AtomicBool::new(false),
            latency: AtomicUsize::new(latency),
            dry: AtomicU64::new(0),
            gain: AtomicU64::new(f64::NAN.to_bits()),
        }
    }
}

/// To the plug-ins and back.
pub(crate) enum Way {
    /// In a process of this one's.
    Here(Box<Here>),
    /// In a rack.
    Rack(Far),
}

impl Way {
    /// Hands a quantum over, and puts what comes back into `played`. It never
    /// waits.
    pub(crate) fn next(&mut self, coming: &Single, played: &mut Single) -> Answer {
        match self {
            Self::Here(way) => way.next(coming, played),
            Self::Rack(way) => way.next(coming, played),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_counted_from_the_last_gap_on() {
        let mut since = Since::Opened;
        let mut after = |came| {
            since.count(came);
            since
        };
        assert_eq!(after(Came::NotYet), Since::Opened);
        assert_eq!(after(Came::Sound), Since::Always);
        assert_eq!(after(Came::Late), Since::Always);
        assert_eq!(after(Came::NotYet), Since::Again(0));
        assert_eq!(after(Came::NotYet), Since::Again(0));
        assert_eq!(after(Came::Sound), Since::Again(1));
        // It comes too late, but it goes in.
        assert_eq!(after(Came::Late), Since::Again(2));
        assert_eq!(after(Came::Sound), Since::Again(3));
        assert_eq!(after(Came::Nothing), Since::Again(0));
        assert_eq!(after(Came::Late), Since::Again(1));
    }
}
