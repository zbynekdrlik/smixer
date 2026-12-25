//! Where two recordings of the same mix are not the same, moment by moment.

use std::cmp::Ordering;

use super::{SOUND, db, height, power};

/// The moments of a part that are searched for faults, of about 5 ms each.
pub(super) const MOMENTS: usize = 16;
/// One is far softer when it has only so much of the power of the other, -12
/// dB, the usual difference taken off.
const FAR_SOFTER: f64 = 1.0 / 16.0;
/// The level of a part is not the usual one from here on, -6 dB.
const SOFTER: f64 = 0.25;
/// It is not the same sound when what is left has so much of the louder one's
/// power, or its highest sample so much of the square of the louder one's
/// highest. A level that is half or twice as high leaves that much.
const UNLIKE: f64 = 0.25;
/// When as much as this is usually left, -12 dB, more of it tells nothing.
const ALIKE: f64 = 1.0 / 16.0;
/// The longest silence in both that a fault goes on in, seconds.
const PAUSE: f64 = 2.0;

/// The faults of three kinds. What is a fault of one is none of the next.
#[derive(Debug, Clone, PartialEq)]
pub struct Faults {
    /// One is silent or far softer than the other.
    pub absent: Vec<Fault>,
    /// The second one is louder or softer than usual by 6 dB or more.
    pub level: Vec<Fault>,
    /// It is not the same sound.
    pub unlike: Unlike,
}

/// The faults of the last kind, if they can be told.
#[derive(Debug, Clone, PartialEq)]
pub enum Unlike {
    At(Vec<Fault>),
    /// So much is usually left when one is taken from the other, dB under the
    /// louder one.
    Unknown(f64),
}

/// A time in which something is wrong. Of several the heaviest is the first, by
/// how high and how long what is left is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fault {
    /// Its first frame, in the first recording.
    pub at: u64,
    pub frames: u64,
    /// The level of both, and of what is left when one is taken from the other
    /// and the usual difference is taken off.
    pub levels: [f64; 2],
    pub rest: f64,
    weight: f64,
}

/// Some frames that are a fault.
struct Moment {
    at: u64,
    /// The mean powers of both and of what is left.
    powers: [f64; 3],
    /// Which one is the louder one.
    louder: Ordering,
    /// So often there was the sound of both before it, or frames left out.
    before: usize,
}

/// Looks for faults in one piece after the other.
pub(super) struct Search {
    /// The frames of a part and of a moment.
    part: usize,
    size: usize,
    /// The frames of the longest pause.
    pause: u64,
    /// By this the second one is as loud as the first one, usually.
    scale: f64,
    absent: Vec<Moment>,
    level: Vec<Moment>,
    unlike: Vec<Moment>,
    /// How much was left in every moment with the sound of both, of the power
    /// of the louder one.
    left: Vec<f64>,
    before: usize,
    /// The frame after the last piece.
    next: u64,
}

impl Search {
    /// For parts of so many frames, and a second one that is usually `gain` dB
    /// louder.
    pub(super) fn new(part: usize, rate: f64, gain: f64) -> Search {
        Search {
            part,
            size: part / MOMENTS,
            pause: (PAUSE * rate) as u64,
            scale: 10f64.powf(-gain / 20.0),
            absent: vec![],
            level: vec![],
            unlike: vec![],
            left: vec![],
            before: 0,
            next: 0,
        }
    }

    /// Takes a piece of both from the frame `at` on.
    pub(super) fn piece(&mut self, at: u64, first: &[f64], second: &[f64]) {
        if at != self.next {
            self.before += 1;
        }
        self.next = at + first.len() as u64;
        let rest: Vec<f64> = (first.iter().zip(second))
            .map(|(one, two)| two * self.scale - one)
            .collect();
        for (at, part) in cut(at, self.part, [first, second, &rest]) {
            self.part(at, part);
        }
        for (at, moment) in cut(at, self.size, [first, second, &rest]) {
            self.moment(at, moment);
        }
    }

    /// What `samples` of both are like with the usual difference taken off: the
    /// powers of the softer and the louder one, and all as a fault. None when
    /// both are silent.
    fn weigh(&self, at: u64, samples: [&[f64]; 3]) -> Option<(f64, f64, Moment)> {
        let powers = samples.map(power);
        let (first, second) = (powers[0], powers[1] * self.scale * self.scale);
        let (softer, louder) = (first.min(second), first.max(second));
        (louder >= SOUND).then_some((
            softer,
            louder,
            Moment {
                at,
                powers,
                louder: first.total_cmp(&second),
                before: self.before,
            },
        ))
    }

    fn part(&mut self, at: u64, samples: [&[f64]; 3]) {
        if let Some((softer, louder, part)) = self.weigh(at, samples)
            && softer <= SOFTER * louder
        {
            self.level.push(part);
        }
    }

    fn moment(&mut self, at: u64, samples: [&[f64]; 3]) {
        let Some((softer, louder, moment)) = self.weigh(at, samples) else {
            return;
        };
        if softer <= FAR_SOFTER * louder {
            self.absent.push(moment);
            return;
        }
        self.before += 1;
        let [one, two, rest] = samples.map(height);
        let highest = one.max(two * self.scale * self.scale);
        self.left.push(moment.powers[2] / louder);
        if moment.powers[2] >= UNLIKE * louder || rest >= UNLIKE * highest {
            self.unlike.push(moment);
        }
    }

    /// What was found. Faults of one kind less than a part apart are one, and
    /// so are those in which the same one is absent when there is only a pause
    /// between them.
    pub(super) fn found(mut self) -> Faults {
        let (part, size) = (self.part as u64, self.size as u64);
        let near = |one: &Moment, next: &Moment| next.at - one.at < part;
        let pause = |one: &Moment, next: &Moment| {
            one.before == next.before && next.at - one.at <= self.pause
        };
        let mut absent = joined(&self.absent, size, |one, next| {
            one.louder == next.louder && (near(one, next) || pause(one, next))
        });
        // The moments in which it goes and comes back belong to it.
        leave(&mut self.level, part, &absent);
        let mut level = joined(&self.level, part, |one, next| {
            one.louder == next.louder && next.at - one.at == part
        });
        leave(&mut self.unlike, size, &absent);
        leave(&mut self.unlike, size, &level);
        let mut unlike = joined(&self.unlike, size, near);
        for faults in [&mut absent, &mut level, &mut unlike] {
            faults.sort_by(|one, two| two.weight.total_cmp(&one.weight));
        }
        self.left.sort_by(f64::total_cmp);
        let usual = self.left.get(self.left.len() / 2).copied();
        Faults {
            absent,
            level,
            unlike: match usual {
                Some(usual) if usual >= ALIKE => Unlike::Unknown(db(usual)),
                _ => Unlike::At(unlike),
            },
        }
    }
}

/// Pieces of `size` frames, each with its first frame; the first of all is `at`.
fn cut(
    at: u64,
    size: usize,
    [one, two, rest]: [&[f64]; 3],
) -> impl Iterator<Item = (u64, [&[f64]; 3])> {
    let pieces = one
        .chunks(size)
        .zip(two.chunks(size))
        .zip(rest.chunks(size));
    (at..)
        .step_by(size)
        .zip(pieces)
        .map(|(at, ((one, two), rest))| (at, [one, two, rest]))
}

/// Takes those of the `moments` of `size` frames out that touch one of the
/// `faults`, which are in their order.
fn leave(moments: &mut Vec<Moment>, size: u64, faults: &[Fault]) {
    moments.retain(|moment| {
        let next = faults.partition_point(|fault| fault.at + fault.frames < moment.at);
        (faults.get(next)).is_none_or(|fault| moment.at + size < fault.at)
    });
}

/// The faults that these `moments` of `size` frames are, in their order; those
/// that `belong` together are one.
fn joined(moments: &[Moment], size: u64, belong: impl Fn(&Moment, &Moment) -> bool) -> Vec<Fault> {
    (moments.chunk_by(belong))
        .filter_map(|moments| {
            let (first, last) = (moments.first()?, moments.last()?);
            let mean = |of: usize| {
                let sum: f64 = moments.iter().map(|moment| moment.powers[of]).sum();
                db(sum / moments.len() as f64)
            };
            Some(Fault {
                at: first.at,
                frames: last.at + size - first.at,
                levels: [mean(0), mean(1)],
                rest: mean(2),
                weight: moments.iter().map(|moment| moment.powers[2].sqrt()).sum(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
