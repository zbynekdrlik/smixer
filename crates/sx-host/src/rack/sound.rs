//! The engine's half of a chain in a rack that the sound runs through.

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::ring::Ring;
use crate::gather::Single;
use crate::live::AHEAD;
use crate::way::{Answer, Came, Shared, Since};

/// What the sound's half has seen, over all racks.
#[derive(Default)]
pub(crate) struct Counts {
    /// Quanta that were to be handed over.
    pub(crate) quanta: AtomicU64,
    /// Those that did not come back in time.
    pub(crate) missed: AtomicU64,
    /// Those in a row that nothing at all came back for.
    pub(crate) unanswered: AtomicU64,
}

/// So many rings of the bell wait at most until the rack hears them. The place
/// for them is finite, and without room in it the sound would wait. One that has
/// so many to hear yet needs no more of them.
const RINGS: u64 = 256;

/// The way to one rack.
pub(crate) struct Link {
    ring: Ring,
    /// Its standard input: one byte for each quantum.
    bell: Box<dyn Write + Send>,
    /// How often it was rung.
    rung: u64,
    /// The number of the last quantum.
    last: u64,
    /// The plug-ins there got the sound from the first quantum on.
    is_first: bool,
}

impl Link {
    pub(crate) fn new(ring: Ring, bell: impl Write + Send + 'static) -> Self {
        Self {
            ring,
            bell: Box::new(bell),
            rung: 0,
            last: 0,
            is_first: false,
        }
    }

    /// Tells the rack that there is a quantum. False when it is gone.
    fn ring(&mut self) -> bool {
        if self.ring.unheard(self.rung) >= RINGS {
            return true;
        }
        self.rung += 1;
        self.bell.write(&[1]).is_ok()
    }
}

/// Where the way to a new rack waits for the sound, and the one to the old rack
/// for somebody who may close its files.
#[derive(Default)]
struct Slot {
    new: Option<Box<Link>>,
    old: Option<Box<Link>>,
}

/// The sound's half. It gets the way to another rack when that takes the place
/// of one that ended.
pub(crate) struct Far {
    link: Option<Box<Link>>,
    slot: Arc<Mutex<Slot>>,
    shared: Arc<Shared>,
    counts: Arc<Counts>,
    latency: usize,
}

/// Hands the way to a new rack to the sound's half.
pub(crate) struct Links(Arc<Mutex<Slot>>);

impl Links {
    pub(crate) fn hand_over(&self, link: Link) {
        let link = Some(Box::new(link));
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = (slot.old.take(), std::mem::replace(&mut slot.new, link));
        drop(slot);
        // Not under the lock: it closes files.
        drop(before);
    }
}

impl Far {
    pub(crate) fn new(mut link: Link, shared: Arc<Shared>, counts: Arc<Counts>) -> (Self, Links) {
        link.is_first = true;
        let slot = Arc::new(Mutex::new(Slot::default()));
        let latency = shared.latency.load(Ordering::Relaxed);
        let far = Self {
            link: Some(Box::new(link)),
            slot: Arc::clone(&slot),
            shared,
            counts,
            latency,
        };
        (far, Links(slot))
    }

    pub(crate) fn next(&mut self, coming: &Single, played: &mut Single) -> Answer {
        self.counts.quanta.fetch_add(1, Ordering::Relaxed);
        // The sound does not wait for the lock. Who has it holds it for a moment,
        // and the next quantum finds what is there.
        if let Ok(mut slot) = self.slot.try_lock()
            && let Some(link) = slot.new.take()
        {
            slot.old = self.link.replace(link);
            self.counts.unanswered.store(0, Ordering::Relaxed);
        }
        // The way to a new rack comes before this is taken back.
        let there = !self.shared.unsettled.load(Ordering::Acquire);
        let Some(link) = self.link.as_mut().filter(|_| there) else {
            return self.answer(Came::Nothing, false);
        };
        let is_first = link.is_first;
        link.last += 1;
        let last = link.last;
        if link.ring.hand(last, coming) && !link.ring() {
            return self.answer(Came::Nothing, false);
        }
        let Some(of) = last.checked_sub(AHEAD as u64).filter(|of| *of > 0) else {
            self.latency = self.shared.latency.load(Ordering::Acquire);
            played.iter_mut().for_each(|channel| channel.fill(0.0));
            return Answer {
                since: if is_first {
                    Since::Opened
                } else {
                    Since::Again(0)
                },
                ..self.answer(Came::NotYet, true)
            };
        };
        let Some(mut answer) = link.ring.take(of, played) else {
            self.counts.missed.fetch_add(1, Ordering::Relaxed);
            self.counts.unanswered.fetch_add(1, Ordering::Relaxed);
            return self.answer(Came::Late, true);
        };
        self.counts.unanswered.store(0, Ordering::Relaxed);
        if answer.came == Came::Late {
            self.counts.missed.fetch_add(1, Ordering::Relaxed);
        }
        if !is_first && matches!(answer.since, Since::Opened | Since::Always) {
            answer.since = Since::Again(of);
        }
        self.latency = answer.latency;
        answer
    }

    /// One of this side. What the plug-ins have inside the next one of the rack
    /// tells.
    fn answer(&self, came: Came, settled: bool) -> Answer {
        Answer {
            came,
            since: Since::Again(0),
            settled,
            latency: self.latency,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;
    use crate::rack::ring::ring;

    const QUANTUM: usize = 4;
    /// With one on its way out, this one comes back at its handing over.
    const LAG: u64 = AHEAD as u64;

    /// A bell that counts, and that is gone when it is told so.
    #[derive(Clone, Default)]
    struct Bell(Arc<AtomicU64>);

    const GONE: u64 = 1 << 32;

    impl Write for Bell {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.fetch_add(1, Ordering::Relaxed) >= GONE {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Sides {
        far: Far,
        links: Links,
        counts: Arc<Counts>,
        shared: Arc<Shared>,
        rack: Ring,
        bell: Bell,
    }

    fn sides() -> Sides {
        let (engine, rack) = ring(QUANTUM);
        let (shared, counts) = (Arc::new(Shared::new(700)), Arc::new(Counts::default()));
        let bell = Bell::default();
        let link = Link::new(engine, bell.clone());
        let (far, links) = Far::new(link, Arc::clone(&shared), Arc::clone(&counts));
        Sides {
            far,
            links,
            counts,
            shared,
            rack,
            bell,
        }
    }

    fn silence() -> Single {
        [vec![0.0; QUANTUM], vec![0.0; QUANTUM]]
    }

    fn sound(since: Since) -> Answer {
        Answer {
            came: Came::Sound,
            since,
            settled: true,
            latency: 700,
        }
    }

    impl Sides {
        fn next(&mut self) -> Answer {
            self.far.next(&silence(), &mut silence())
        }
    }

    #[test]
    fn a_rack_that_took_the_place_of_another_has_the_sound_from_its_first_quantum_on() {
        let mut sides = sides();
        let begins = |since| Answer {
            came: Came::NotYet,
            ..sound(since)
        };
        for number in 1..=LAG {
            assert_eq!(sides.next(), begins(Since::Opened));
            sides.rack.give(number, sound(Since::Always), &silence());
        }
        assert_eq!(sides.next(), sound(Since::Always));

        let (engine, rack) = ring(QUANTUM);
        sides.links.hand_over(Link::new(engine, Bell::default()));
        for number in 1..=LAG {
            assert_eq!(sides.next(), begins(Since::Again(0)));
            rack.give(number, sound(Since::Always), &silence());
        }
        assert_eq!(sides.next(), sound(Since::Again(1)));
        assert_eq!(sides.next(), sound(Since::Again(2)));
        // One that counts by itself had a gap.
        rack.give(LAG, sound(Since::Again(1)), &silence());
        assert_eq!(sides.next(), sound(Since::Again(1)));
    }

    #[test]
    fn what_does_not_come_back_is_counted_until_something_does() {
        let mut sides = sides();
        (0..LAG).for_each(|_| assert_eq!(sides.next().came, Came::NotYet));
        for number in 1..=5 {
            assert_eq!(sides.next().came, Came::Late);
            assert_eq!(sides.counts.unanswered.load(Ordering::Relaxed), number);
        }
        // The next one looks for quantum 6.
        let late = Answer {
            came: Came::Late,
            ..sound(Since::Always)
        };
        sides.rack.give(6, late, &silence());
        assert_eq!(sides.next(), late);
        assert_eq!(sides.counts.unanswered.load(Ordering::Relaxed), 0);
        assert_eq!(sides.counts.missed.load(Ordering::Relaxed), 6);
        assert_eq!(sides.counts.quanta.load(Ordering::Relaxed), LAG + 6);
        // And nothing is counted while there is nobody to answer.
        sides.shared.unsettled.store(true, Ordering::Relaxed);
        assert_eq!(sides.next().came, Came::Nothing);
        assert_eq!(sides.counts.unanswered.load(Ordering::Relaxed), 0);
    }

    /// A pipe has room for some thousand bytes, and then writing one waits.
    #[test]
    fn a_rack_that_does_not_listen_is_not_rung_for_without_end() {
        let mut sides = sides();
        let all = 3 * RINGS;
        for number in 1..=all {
            sides.next();
            sides.rack.give(number, sound(Since::Always), &silence());
        }
        assert_eq!(sides.bell.0.load(Ordering::Relaxed), RINGS);
        sides.rack.heard(100);
        for number in all + 1..=2 * all {
            sides.next();
            sides.rack.give(number, sound(Since::Always), &silence());
        }
        assert_eq!(sides.bell.0.load(Ordering::Relaxed), RINGS + 100);
    }

    #[test]
    fn a_rack_that_is_gone_brings_nothing() {
        let mut sides = sides();
        assert_eq!(sides.next().came, Came::NotYet);
        sides.bell.0.store(GONE, Ordering::Relaxed);
        let answer = sides.next();
        assert_eq!((answer.came, answer.settled), (Came::Nothing, false));
    }
}
