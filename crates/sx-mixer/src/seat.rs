//! The place of a chain of plug-ins in the sound. It has room for two of them:
//! the one that is heard, and another one that hears the same, so that it can
//! take over at once. And plug-ins may come only after the sound has begun:
//! until then it goes through as it is, because a stream with one sound
//! untreated is better than none.

use std::sync::Arc;

use astack_core::ramp::{GAIN_MS, Ramp, samples};
use astack_core::{Choice, Insert};
use rtrb::{Consumer, Producer, RingBuffer};

/// So many may be on their way at once. They pile up only while there is no
/// sound.
const ORDERS: usize = 16;

enum Order<I> {
    /// Into the place of this number, which is empty.
    Put(usize, I),
    /// Out of it, as soon as it is not heard any more.
    Take(usize),
}

/// The way to a [`Seat`] from another thread.
pub struct Way<I> {
    orders: Producer<Order<I>>,
    /// Those that were taken out. The sound thread gives no memory back.
    out: Consumer<I>,
    heard: Heard,
}

/// Which of the two is wanted, for whoever switches between them.
#[derive(Clone, Default)]
pub struct Heard(Arc<Choice>);

impl Heard {
    /// Has the one in `place`, 0 or 1, heard from the moment `at` of the stream
    /// on, 0 for at once.
    pub fn set(&self, place: usize, at: u64) {
        self.0.set(place == 1, at);
    }

    /// The place that was wanted last.
    pub fn get(&self) -> usize {
        self.0.get().into()
    }
}

impl<I> Way<I> {
    /// Puts `insert` into the place `place`, 0 or 1, once nobody is there. It is
    /// heard once that one is wanted. False: there is no sound that would take
    /// it.
    #[must_use]
    pub fn put(&mut self, place: usize, insert: I) -> bool {
        self.orders.push(Order::Put(place, insert)).is_ok()
    }

    /// Has the one in `place` taken out, once another one is heard.
    pub fn take(&mut self, place: usize) {
        // Without room there is no sound, and nobody waits for the place.
        let _ = self.orders.push(Order::Take(place));
    }

    /// Drops those that are out.
    pub fn clear(&mut self) {
        while self.out.pop().is_ok() {}
    }

    pub fn heard(&self) -> Heard {
        self.heard.clone()
    }
}

/// How one takes over from the other.
enum Change {
    No,
    /// Both are in the same place in time: over from one to the other.
    Over(usize),
    /// The next one is in another place in time, and the sound cannot be
    /// hurried: there is a hole of its delay, with soft edges, and then every
    /// sound is in its place again.
    Hole(usize),
}

/// A place for one insert and its deputy. An empty one adds no delay.
pub struct Seat<I> {
    inserts: [Option<I>; 2],
    /// These are wanted back.
    leaves: [bool; 2],
    /// The one that is heard; without any the sound goes through as it is.
    now: Option<usize>,
    wanted: Heard,
    /// When the next block is in the stream.
    heard: u64,
    change: Change,
    /// The share of the next one.
    share: Ramp,
    gain: Ramp,
    orders: Consumer<Order<I>>,
    out: Producer<I>,
    /// The sound for the one that is not heard.
    copy: [Vec<f64>; 2],
}

impl<I: Insert> Seat<I> {
    /// An empty place for blocks up to `block` frames, and the way to it.
    pub fn new(rate: u32, block: usize) -> (Way<I>, Self) {
        let (orders, ordered) = RingBuffer::new(ORDERS);
        let (gone, out) = RingBuffer::new(ORDERS);
        let ramp = samples(GAIN_MS, f64::from(rate));
        let heard = Heard::default();
        let seat = Self {
            inserts: [None, None],
            leaves: [false; 2],
            now: None,
            wanted: heard.clone(),
            heard: 0,
            change: Change::No,
            share: Ramp::new(0.0, ramp),
            gain: Ramp::new(1.0, ramp),
            orders: ordered,
            out: gone,
            copy: [vec![0.0; block], vec![0.0; block]],
        };
        let way = Way { orders, out, heard };
        (way, seat)
    }

    /// Takes what has come before there was any sound: nothing has to fade.
    pub fn take(&mut self) {
        self.follow();
        let wanted = self.wanted.get();
        self.now = self.inserts[wanted].is_some().then_some(wanted);
    }

    fn follow(&mut self) {
        while let Ok(order) = self.orders.peek() {
            if let Order::Put(place, _) = order
                && self.inserts[*place].is_some()
            {
                // The one before it goes first.
                return;
            }
            match self.orders.pop() {
                Ok(Order::Put(place, insert)) => self.inserts[place] = Some(insert),
                Ok(Order::Take(place)) => self.leaves[place] = true,
                Err(_) => return,
            }
        }
    }

    /// Lets go who is not heard any more.
    fn leave(&mut self) {
        for place in 0..2 {
            if self.leaves[place] && self.now != Some(place) {
                self.leaves[place] = false;
                if let Some(insert) = self.inserts[place].take() {
                    // As many places as orders: there is room.
                    let _ = self.out.push(insert);
                }
            }
        }
    }

    fn latency_of(&self, place: Option<usize>) -> usize {
        let insert = place.and_then(|place| self.inserts[place].as_ref());
        insert.map_or(0, Insert::latency)
    }

    /// Begins a change if another one is wanted and there.
    fn begin(&mut self) {
        let Some(wanted) = self.wanted.0.due(self.heard).map(usize::from) else {
            return;
        };
        if self.now == Some(wanted) || self.inserts[wanted].is_none() || self.leaves[wanted] {
            return;
        }
        // Without plug-ins until now, these have not heard anything yet.
        let same = self.now.is_some() && self.latency_of(self.now) == self.latency_of(Some(wanted));
        self.change = if same {
            self.share.jump(0.0);
            self.share.set(1.0);
            Change::Over(wanted)
        } else {
            self.gain.set(0.0);
            Change::Hole(wanted)
        };
    }
}

impl<I: Insert> Insert for Seat<I> {
    fn latency(&self) -> usize {
        self.latency_of(self.now)
    }

    fn heard_at(&mut self, time: u64) {
        self.heard = time;
        for insert in self.inserts.iter_mut().flatten() {
            insert.heard_at(time);
        }
    }

    fn process(&mut self, [left, right]: [&mut [f64]; 2], key: [&[f64]; 2]) {
        self.follow();
        if matches!(self.change, Change::No) {
            self.leave();
            self.begin();
        }
        let hole = matches!(self.change, Change::Hole(_));
        if !hole {
            // The end of a hole: what goes in rises, and is heard later.
            fade(&mut self.gain, left, right);
        }
        let other = self.now.map(|now| 1 - now);
        let other = other.filter(|other| self.inserts[*other].is_some());
        let [copy_left, copy_right] = &mut self.copy;
        let copy = [&mut copy_left[..left.len()], &mut copy_right[..right.len()]];
        if other.is_some() {
            copy[0].copy_from_slice(left);
            copy[1].copy_from_slice(right);
        }
        if let Some(insert) = self.now.and_then(|now| self.inserts[now].as_mut()) {
            insert.process([left, right], key);
        }
        let [copy_left, copy_right] = copy;
        if let Some(insert) = other.and_then(|other| self.inserts[other].as_mut()) {
            insert.process([copy_left, copy_right], key);
        }
        match self.change {
            Change::No => {}
            Change::Over(next) => {
                let copies = copy_left.iter().zip(copy_right.iter());
                let sound = left.iter_mut().zip(right.iter_mut());
                for ((left, right), (next_left, next_right)) in sound.zip(copies) {
                    let share = self.share.tick();
                    *left += (next_left - *left) * share;
                    *right += (next_right - *right) * share;
                }
                if !self.share.is_moving() {
                    self.now = Some(next);
                    self.change = Change::No;
                }
            }
            Change::Hole(next) => {
                fade(&mut self.gain, left, right);
                if !self.gain.is_moving() {
                    // From the next block on the sound comes in another place.
                    // What it has from before would be heard at a wrong time.
                    if let Some(insert) = &mut self.inserts[next]
                        && self.now.is_some()
                    {
                        insert.restart();
                    }
                    self.now = Some(next);
                    self.gain.set(1.0);
                    self.change = Change::No;
                }
            }
        }
    }

    fn restart(&mut self) {
        for insert in self.inserts.iter_mut().flatten() {
            insert.restart();
        }
    }
}

fn fade(gain: &mut Ramp, left: &mut [f64], right: &mut [f64]) {
    // It rests at one only: after a hole it rises at once.
    if gain.is_moving() {
        for (left, right) in left.iter_mut().zip(right) {
            let gain = gain.tick();
            *left *= gain;
            *right *= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;

    const RATE: u32 = 1_000;
    /// Frames of a fade.
    const FADE: usize = (GAIN_MS * RATE as f64 / 1_000.0) as usize;
    /// The longest block.
    const BLOCK: usize = 20;

    /// Counts how often it began anew, and marks the sound it had.
    struct Marks {
        mark: f64,
        latency: usize,
        heard: Vec<f64>,
        restarts: usize,
        told: u64,
        /// Hears when it is dropped.
        _here: Sender<()>,
    }

    fn marks(mark: f64, latency: usize) -> (Marks, Receiver<()>) {
        let (_here, gone) = channel();
        let marks = Marks {
            mark,
            latency,
            heard: Vec::new(),
            restarts: 0,
            told: 0,
            _here,
        };
        (marks, gone)
    }

    impl Insert for Marks {
        fn latency(&self) -> usize {
            self.latency
        }

        fn process(&mut self, [left, right]: [&mut [f64]; 2], key: [&[f64]; 2]) {
            assert_eq!(left, right);
            assert_eq!(key[0], [0.5]);
            self.heard.extend_from_slice(left);
            left.fill(self.mark);
            right.fill(self.mark);
        }

        fn heard_at(&mut self, time: u64) {
            self.told = time;
        }

        fn restart(&mut self) {
            self.restarts += 1;
        }
    }

    /// Runs a block of ones through it and gives what came out.
    fn run(seat: &mut Seat<Marks>, frames: usize) -> Vec<f64> {
        let (mut left, mut right) = (vec![1.0; frames], vec![1.0; frames]);
        seat.process([&mut left, &mut right], [&[0.5], &[0.5]]);
        assert_eq!(left, right);
        left
    }

    fn falls(sound: &[f64]) -> bool {
        sound.is_sorted_by(|a, b| a > b)
    }

    fn rises(sound: &[f64]) -> bool {
        sound.is_sorted_by(|a, b| a < b)
    }

    #[test]
    fn the_sound_goes_through_an_empty_place_as_it_is() {
        let (_way, mut seat) = Seat::<Marks>::new(RATE, BLOCK);
        seat.take();
        assert_eq!(seat.latency(), 0);
        assert_eq!(run(&mut seat, 10), [1.0; 10]);
        seat.restart();
        assert_eq!(run(&mut seat, 10), [1.0; 10]);
    }

    #[test]
    fn what_was_there_before_the_sound_has_it_from_the_first_frame_on() {
        let (mut way, mut seat) = Seat::new(RATE, BLOCK);
        assert!(way.put(0, marks(9.0, 7).0));
        seat.take();
        assert_eq!(seat.latency(), 7);
        assert_eq!(run(&mut seat, 3), [9.0; 3]);
        seat.restart();
        let marks = seat.inserts[0].take().unwrap();
        assert_eq!((marks.heard, marks.restarts), (vec![1.0; 3], 1));
    }

    #[test]
    fn what_comes_later_takes_over_between_two_fades() {
        let (mut way, mut seat) = Seat::new(RATE, BLOCK);
        assert_eq!(run(&mut seat, 4), [1.0; 4]);
        assert!(way.put(0, marks(9.0, 7).0));
        // The sound without it fades out first, over two blocks here, and its
        // delay does not count yet.
        let mut out = run(&mut seat, FADE - 1);
        assert_eq!(seat.latency(), 0);
        out.extend(run(&mut seat, 3));
        assert!(out[0] < 1.0 && falls(&out[..FADE]), "{out:?}");
        assert_eq!(out[FADE - 1..], [0.0; 3]);
        // Then it has the sound, which fades in.
        assert_eq!(seat.latency(), 7);
        assert_eq!(run(&mut seat, FADE + 2), [9.0; FADE + 2]);
        assert_eq!(run(&mut seat, 2), [9.0; 2]);
        let marks = seat.inserts[0].take().unwrap();
        assert_eq!(marks.restarts, 0);
        let mut heard = marks.heard;
        assert_eq!(heard.split_off(FADE - 1), [1.0; 5]);
        assert!(heard[0] > 0.0 && rises(&heard), "{heard:?}");
    }

    /// One is heard, and the other one has come.
    fn two(latency: usize) -> (Way<Marks>, Seat<Marks>, [Receiver<()>; 2]) {
        let (mut way, mut seat) = Seat::new(RATE, BLOCK);
        let (one, one_gone) = marks(9.0, 7);
        let (other, other_gone) = marks(5.0, latency);
        assert!(way.put(0, one));
        seat.take();
        assert!(way.put(1, other));
        // It hears the same, and nobody hears it.
        assert_eq!(run(&mut seat, 3), [9.0; 3]);
        assert_eq!(seat.inserts[1].as_ref().unwrap().heard, [1.0; 3]);
        (way, seat, [one_gone, other_gone])
    }

    #[test]
    fn two_in_the_same_place_in_time_go_over_into_each_other() {
        let (way, mut seat, _gone) = two(7);
        let sound = |seat: &mut Seat<Marks>, wanted, rises_to: fn(&[f64]) -> bool| {
            way.heard().set(wanted, 0);
            // Over two blocks.
            let mut out = run(seat, 4);
            out.extend(run(seat, FADE));
            assert!(rises_to(&out[..FADE]), "{out:?}");
            assert!(out.iter().all(|sample| (5.0..=9.0).contains(sample)));
            out[FADE - 1..].to_vec()
        };
        assert_eq!(sound(&mut seat, 1, falls), [5.0; 5]);
        assert_eq!(run(&mut seat, 2), [5.0; 2]);
        assert_eq!(sound(&mut seat, 0, rises), [9.0; 5]);
        // Neither missed anything, nor began anew.
        for marks in seat.inserts.iter().flatten() {
            assert_eq!((marks.heard.len(), marks.restarts), (33, 0));
            assert!(marks.heard.iter().all(|sample| *sample == 1.0));
        }
        seat.restart();
        assert!(
            seat.inserts
                .iter()
                .flatten()
                .all(|marks| marks.restarts == 1)
        );
    }

    #[test]
    fn the_other_one_waits_for_its_moment() {
        let (way, mut seat, _gone) = two(7);
        way.heard().set(1, 5_000);
        assert_eq!(way.heard().get(), 1);
        seat.heard_at(4_999);
        assert_eq!(run(&mut seat, 4), [9.0; 4]);
        seat.heard_at(5_000);
        assert!(falls(&run(&mut seat, 4)));
        // Everyone in it is told the same.
        assert!(seat.inserts.iter().flatten().all(|it| it.told == 5_000));
    }

    #[test]
    fn one_with_another_delay_takes_over_between_two_fades() {
        let (way, mut seat, _gone) = two(8);
        way.heard().set(1, 0);
        let out = run(&mut seat, FADE + 2);
        assert!(out[0] < 9.0 && falls(&out[..FADE]), "{out:?}");
        assert_eq!(out[FADE - 1..], [0.0; 3]);
        assert_eq!(seat.latency(), 8);
        // What it had from before is not heard, and what it has now rises.
        let marks = seat.inserts[1].as_mut().unwrap();
        assert_eq!(std::mem::take(&mut marks.restarts), 1);
        marks.heard.clear();
        assert_eq!(run(&mut seat, FADE + 1), [5.0; FADE + 1]);
        let heard = &seat.inserts[1].as_ref().unwrap().heard;
        assert!(rises(&heard[..FADE]), "{heard:?}");
        assert_eq!(heard[FADE - 1..], [1.0; 2]);
    }

    #[test]
    fn one_goes_only_when_it_is_not_heard_any_more() {
        let (mut way, mut seat, [one, other]) = two(7);
        let is_gone = |here: &Receiver<()>| {
            here.try_recv()
                .is_err_and(|e| matches!(e, std::sync::mpsc::TryRecvError::Disconnected))
        };
        way.take(0);
        // Its successor waits for it.
        assert!(way.put(0, marks(3.0, 7).0));
        run(&mut seat, 2);
        way.clear();
        assert!(!is_gone(&one), "it is heard");
        way.heard().set(1, 0);
        run(&mut seat, FADE);
        assert!(seat.inserts[0].is_some(), "it still sounded in this block");
        run(&mut seat, 1);
        assert!(seat.inserts[0].is_none());
        assert!(!is_gone(&one), "it is dropped here");
        way.clear();
        assert!(is_gone(&one) && !is_gone(&other));
        // Nobody is there yet who could take over.
        way.heard().set(0, 0);
        run(&mut seat, 1);
        run(&mut seat, FADE);
        assert_eq!(run(&mut seat, 2), [3.0; 2]);
        // Whoever comes when there is no sound waits, but not for ever.
        assert!((0..ORDERS).all(|_| way.put(1, marks(1.0, 7).0)));
        assert!(!way.put(1, marks(1.0, 7).0));
    }
}
