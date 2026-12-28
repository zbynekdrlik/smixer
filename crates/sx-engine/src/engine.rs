//! The sound thread's side: everything that happens to a block.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use astack_core::ramp::{GAIN_MS, Ramp, samples};
use astack_core::sanitize::sanitize;
use astack_core::{Insert, is_due};
use astack_delay::Delay;
use astack_dynamics::Limiter;
use dstack_audio_io::{Block, Process};
use rtrb::Producer;
use sx_proto::{LISTEN_OUTPUTS, STREAM_OUTPUTS};

use crate::couple::{Compared, Couple};
use crate::loudness::mesh;
use crate::shared::{InsertShared, Shared};

/// How long the headphones take to go out and to come in again.
const PHONES_MS: f64 = 10.0;
/// Frames that never came and are computed all the same, as silence, so that
/// everything on the way counts on and stays in its place. After a longer loss
/// that would take the sound thread too long: the inserts start again then, and
/// what would have passed the faders meanwhile is missing too: a second gap as
/// long as the loss, later by the time from the faders to the stream.
const CATCH_UP: u64 = 2_048;
/// How long a change of a strip's source takes.
const CHANGE_MS: f64 = 20.0;
/// How long a change of what HOLD does takes. It is told once a second.
const LEAD_MS: f64 = 1_000.0;

/// Where the headphones listen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tap {
    #[default]
    Stream,
    Strip(usize),
    Submaster(usize),
    /// Behind so many inserts of a path.
    Inside(Path, usize),
}

/// A row of inserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Path {
    /// The strip, and which of its sources.
    Source(usize, usize),
    Strip(usize),
    Submaster(usize),
}

impl Tap {
    /// Behind how many inserts of `path` it listens, if it does there.
    fn behind(self, path: Path) -> Option<usize> {
        match self {
            Self::Inside(at, behind) if at == path => Some(behind),
            _ => None,
        }
    }
}

/// Everything the sound thread is told, always as a whole: it takes the newest
/// one before a block, so nothing can get lost or come half. Gains are linear.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    pub strips: Vec<StripSettings>,
    pub submasters: Vec<SubmasterSettings>,
    pub listen: Tap,
    /// For the headphones.
    pub listen_gain: f64,
    pub plan: Plan,
    /// A whole tuning on its way.
    pub turn: Option<Turn>,
    /// The two sources that are compared.
    pub compared: Option<Compared>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SubmasterSettings {
    /// Of its fader; nothing when it is muted.
    pub gain: f64,
    /// What HOLD makes the sound louder by before its inserts.
    pub lead: f64,
}

/// The moment from which on a whole tuning is in the stream. Each place changes
/// when the sound comes through it that is there then.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Turn {
    /// The media time of that moment.
    pub at: u64,
    /// Every source of every strip as it is until then.
    pub before: Vec<Vec<SourceSettings>>,
}

/// How the total delay is shared out, in frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// From a sample's stamp to the limiter.
    pub total: i64,
    /// The part of it behind the strips' faders, unless the inserts of a
    /// submaster need longer.
    pub faders_ahead: i64,
}

impl Plan {
    /// What a submaster whose inserts add `submaster` holds in front of them.
    /// Should inserts that needed longer than the part need less one day, what
    /// passed the faders before that is heard too early, by what they needed
    /// more.
    pub fn held(self, submaster: i64) -> i64 {
        (self.faders_ahead - submaster).max(0)
    }

    /// What is left before a strip's fader for the way of a source to the mixer
    /// and its wait, when the inserts there add `before` and those of the
    /// submaster `submaster`.
    pub fn room(self, before: i64, submaster: i64) -> i64 {
        self.total - before - submaster - self.held(submaster)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StripSettings {
    /// What goes to the left and to the right, with fader, pan and mute in it.
    pub sides: [f64; 2],
    /// The source that is heard.
    pub source: usize,
    pub sources: Vec<SourceSettings>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SourceSettings {
    pub trim: f64,
    /// Frames from a sample's stamp to the mixer: the network's part, and what
    /// it arrives later than the others.
    pub late: i64,
}

/// A stereo buffer.
pub(crate) struct Stereo {
    left: Box<[f64]>,
    right: Box<[f64]>,
}

impl Stereo {
    pub fn new(frames: usize) -> Self {
        Self {
            left: vec![0.0; frames].into(),
            right: vec![0.0; frames].into(),
        }
    }

    fn first(&self, frames: usize) -> [&[f64]; 2] {
        [&self.left, &self.right].map(|side| side.get(..frames).unwrap_or_default())
    }

    fn first_mut(&mut self, frames: usize) -> [&mut [f64]; 2] {
        [&mut self.left, &mut self.right].map(|side| side.get_mut(..frames).unwrap_or_default())
    }

    fn take(&mut self, from: &Self, frames: usize) {
        for (to, from) in self.first_mut(frames).into_iter().zip(from.first(frames)) {
            to.copy_from_slice(from);
        }
    }
}

pub(crate) struct Source {
    pub channels: [usize; 2],
    pub trim: Ramp,
    /// What counts until the moment `turn` of the stream, and from then on.
    pub before: SourceSettings,
    pub set: SourceSettings,
    pub turn: u64,
    pub line: Delay,
    pub inserts: Vec<Box<dyn Insert>>,
    pub sound: Stereo,
}

pub(crate) struct Strip {
    pub sources: Vec<Source>,
    /// The source that is heard, the one asked for, and the one that goes out.
    pub chosen: usize,
    pub asked: usize,
    pub before: usize,
    pub change: Ramp,
    pub inserts: Vec<Box<dyn Insert>>,
    pub sides: [Ramp; 2],
    pub submaster: usize,
    /// The chosen source as it comes to the inserts.
    pub input: Stereo,
    /// The sound before the fader.
    pub sound: Stereo,
}

/// What steers the inserts of a submaster.
pub(crate) struct Key {
    /// The places of the submasters it is the sum of.
    pub of: Vec<usize>,
    pub sound: Stereo,
}

pub(crate) struct Submaster {
    /// Holds the sum of the strips until it is time for the inserts.
    pub line: Delay,
    /// What HOLD does before the inserts.
    pub lead: Ramp,
    pub inserts: Vec<Box<dyn Insert>>,
    pub gain: Ramp,
    /// The sound as it comes to the inserts.
    pub input: Stereo,
    /// The sound before the fader.
    pub sound: Stereo,
}

/// The mixer in the sound thread. It is a [`Process`]: a Dante device, a file
/// or a test drives it, and gives every block with the media time of its first
/// frame. It goes by that time alone; a device that says "discontinuity" tells
/// it nothing new.
pub struct Engine {
    pub(crate) block: usize,
    pub(crate) plan: Plan,
    /// The time of the next block, if nothing is lost, and whether the last
    /// one brought a time of its own.
    pub(crate) next: Option<u64>,
    pub(crate) timed: bool,
    pub(crate) strips: Vec<Strip>,
    pub(crate) submasters: Vec<Submaster>,
    /// The order the submasters are computed in.
    pub(crate) order: Vec<usize>,
    /// The key of every submaster.
    pub(crate) keys: Vec<Key>,
    pub(crate) limiter: Limiter,
    pub(crate) stream: Stereo,
    pub(crate) headphones: Stereo,
    pub(crate) listen: Tap,
    /// Where the headphones go next, once they are silent.
    pub(crate) listen_next: Tap,
    pub(crate) phones: Ramp,
    /// How loud the headphones get what they listen to, and will.
    pub(crate) level: Ramp,
    pub(crate) level_next: f64,
    pub(crate) settings: triple_buffer::Output<Settings>,
    pub(crate) meters: Producer<f32>,
    /// The headphones for another thread, while it wants them.
    pub(crate) ears: Producer<f32>,
    /// Two sources as they come in for another thread, while it compares them.
    pub(crate) couple: Couple,
    pub(crate) shared: Arc<Shared>,
}

/// A gain's way to a new value.
pub(crate) fn gain_ramp(rate: u32, value: f64) -> Ramp {
    Ramp::new(value, samples(GAIN_MS, f64::from(rate)))
}

/// The way of what HOLD does: until it is told the next value.
pub(crate) fn lead_ramp(rate: u32, value: f64) -> Ramp {
    Ramp::new(value, samples(LEAD_MS, f64::from(rate)))
}

/// The way from one source to another.
pub(crate) fn change_ramp(rate: u32) -> Ramp {
    Ramp::new(1.0, samples(CHANGE_MS, f64::from(rate)))
}

/// The way of the headphones from one sound to another.
pub(crate) fn phones_ramp(rate: u32) -> Ramp {
    Ramp::new(1.0, samples(PHONES_MS, f64::from(rate)))
}

/// Frames all of `inserts` add.
pub(crate) fn latency(inserts: &[Box<dyn Insert>]) -> i64 {
    inserts.iter().map(|insert| insert.latency() as i64).sum()
}

/// How many sounds are measured: every strip and submaster before its fader and
/// as it comes to its inserts, and the stream.
pub(crate) fn measured(strips: usize, submasters: usize) -> usize {
    2 * (strips + submasters) + 1
}

fn amplify([left, right]: [&mut [f64]; 2], gain: &mut Ramp) {
    if !gain.is_moving() && gain.value() == 1.0 {
        return;
    }
    for (l, r) in left.iter_mut().zip(right) {
        let gain = gain.tick();
        *l *= gain;
        *r *= gain;
    }
}

/// Adds `from` through the gains `sides` to `to`; the highest levels added
/// come back.
fn add(from: [&[f64]; 2], sides: [&mut Ramp; 2], to: [&mut [f64]; 2]) -> [f64; 2] {
    let mut peaks = [0.0_f64; 2];
    for (((from, gain), to), peak) in from.into_iter().zip(sides).zip(to).zip(&mut peaks) {
        for (from, to) in from.iter().zip(to) {
            let sample = from * gain.tick();
            *peak = peak.max(sample.abs());
            *to += sample;
        }
    }
    peaks
}

fn highest([left, right]: [&[f64]; 2]) -> [f64; 2] {
    [left, right].map(|side| side.iter().fold(0.0, |peak: f64, x| peak.max(x.abs())))
}

/// From here on a sample is as high as the network can carry it, whatever it
/// was before.
const FULL: f64 = 0.9999;
/// So many of them in a row are no peak that just fits: there the sound was cut
/// off.
const CUT: usize = 3;

/// Whether the sound came with more than fits.
fn is_cut(sides: [&[f64]; 2]) -> bool {
    highest(sides).iter().any(|peak| *peak >= FULL)
        && sides.iter().any(|side| {
            let mut rows = side.windows(CUT);
            rows.any(|row| row.iter().all(|x| x.abs() >= FULL))
        })
}

impl Source {
    /// Takes what counts for the next block, which is in the stream at `heard`.
    /// How late the source arrives comes back.
    fn turn(&mut self, heard: u64) -> i64 {
        if is_due(self.turn, heard) {
            // For good, also when the media time is set back a little.
            self.before = self.set;
        }
        self.trim.set(self.before.trim);
        self.before.late
    }

    /// `input` gets the sound as it comes to the inserts.
    fn process(&mut self, start: u64, wait: i64, input: Option<&mut Stereo>, around: Around<'_>) {
        let frames = around.frames;
        self.line.set_wait(usize::try_from(wait).unwrap_or(0));
        self.line.process(start, self.sound.first_mut(frames));
        amplify(self.sound.first_mut(frames), &mut self.trim);
        if let Some(input) = input {
            input.take(&self.sound, frames);
        }
        around.run(&mut self.inserts, &mut self.sound, None);
    }
}

/// What a row of inserts works for, besides the sound.
struct Around<'a> {
    frames: usize,
    /// When what has come through all of them is in the stream.
    heard: u64,
    /// What is told of each insert.
    said: &'a [InsertShared],
    broken: &'a AtomicU64,
    /// Where the headphones take the sound, when they do here: behind so many
    /// inserts.
    tap: Option<(usize, &'a mut Stereo)>,
}

impl Around<'_> {
    /// Runs `sound` through `inserts`. What comes out broken is silenced, so
    /// that one plug-in cannot spoil the whole stream.
    fn run(mut self, inserts: &mut [Box<dyn Insert>], sound: &mut Stereo, key: Option<&Stereo>) {
        let frames = self.frames;
        self.listen(0, sound);
        let mut rest = latency(inserts);
        for (nth, (insert, said)) in inserts.iter_mut().zip(self.said).enumerate() {
            said.before.add(highest(sound.first(frames)));
            let key = key.map_or([&[][..], &[][..]], |key| key.first(frames));
            rest -= insert.latency() as i64;
            insert.heard_at(self.heard.saturating_add_signed(rest));
            insert.process(sound.first_mut(frames), key);
            if sanitize(sound.first_mut(frames)) {
                Shared::count(self.broken, 1);
            }
            said.behind.add(highest(sound.first(frames)));
            self.listen(nth + 1, sound);
        }
    }

    /// Gives `sound` to the headphones when it is behind as many inserts as
    /// they listen.
    fn listen(&mut self, behind: usize, sound: &Stereo) {
        if let Some((_, to)) = self.tap.as_mut().filter(|(at, _)| *at == behind) {
            to.take(sound, self.frames);
        }
    }
}

impl Strip {
    /// Mixes the source that is heard, and the one that goes out during a
    /// change, into the strip's sound.
    fn choose(&mut self, frames: usize) {
        if !self.change.is_moving() && self.asked != self.chosen {
            self.before = self.chosen;
            self.chosen = self.asked;
            self.change.jump(0.0);
            self.change.set(1.0);
        }
        let Some(chosen) = self.sources.get(self.chosen) else {
            return;
        };
        let new = chosen.sound.first(frames);
        let to = self.sound.first_mut(frames);
        match self.sources.get(self.before) {
            Some(before) if self.change.is_moving() => {
                let old = before.sound.first(frames);
                let [to_l, to_r] = to;
                let new = new[0].iter().zip(new[1]);
                let old = old[0].iter().zip(old[1]);
                for ((l, r), (new, old)) in to_l.iter_mut().zip(to_r).zip(new.zip(old)) {
                    let share = self.change.tick();
                    *l = old.0 + (new.0 - old.0) * share;
                    *r = old.1 + (new.1 - old.1) * share;
                }
            }
            _ => {
                for (to, new) in to.into_iter().zip(new) {
                    to.copy_from_slice(new);
                }
            }
        }
    }
}

impl Engine {
    fn take_settings(&mut self) {
        if !self.settings.update() {
            return;
        }
        let new = self.settings.output_buffer();
        let turn = new.turn.as_ref().map_or(0, |turn| turn.at);
        let before = new.turn.iter().flat_map(|turn| &turn.before).map(Some);
        let before = before.chain(core::iter::repeat(None));
        let strips = self.strips.iter_mut().zip(&new.strips);
        for ((strip, new), before) in strips.zip(before) {
            strip.asked = new.source;
            for (ramp, side) in strip.sides.iter_mut().zip(new.sides) {
                ramp.set(side);
            }
            for (nth, (source, new)) in strip.sources.iter_mut().zip(&new.sources).enumerate() {
                source.set = *new;
                source.before = before.and_then(|it| it.get(nth)).copied().unwrap_or(*new);
                source.turn = turn;
            }
        }
        for (submaster, new) in self.submasters.iter_mut().zip(&new.submasters) {
            submaster.gain.set(new.gain);
            submaster.lead.set(new.lead);
        }
        self.listen_next = new.listen;
        self.level_next = new.listen_gain;
        self.plan = new.plan;
        self.couple.turn(new.compared);
    }

    /// Everything that holds sound forgets it, except the lines of the sources
    /// and the submasters, which know what belongs where.
    fn restart(&mut self) {
        for strip in &mut self.strips {
            let sources = strip.sources.iter_mut().flat_map(|s| &mut s.inserts);
            for insert in sources.chain(&mut strip.inserts) {
                insert.restart();
            }
        }
        for insert in self.submasters.iter_mut().flat_map(|s| &mut s.inserts) {
            insert.restart();
        }
        self.limiter.restart();
    }

    /// Goes to the time `start` of the next block. `given` says whether that
    /// time came with it.
    fn follow(&mut self, start: u64, given: bool) {
        let next = self.next.unwrap_or(start);
        let known = given && self.timed;
        self.timed = given;
        let Some(lost) = start.checked_sub(next) else {
            Shared::count(&self.shared.restarts, u64::from(known));
            self.restart();
            return;
        };
        if known {
            Shared::count(&self.shared.lost_frames, lost);
        }
        if lost > CATCH_UP {
            self.restart();
            return;
        }
        let mut rest = lost as usize;
        while rest > 0 {
            let frames = rest.min(self.block);
            self.compute(None, 0, frames, start - rest as u64);
            rest -= frames;
        }
    }

    /// Computes `frames` frames whose inputs stand in the block from `from`
    /// on, silent without a block, and leaves the result in `stream` and
    /// `headphones`.
    fn compute(&mut self, block: Option<&Block<'_>>, from: usize, frames: usize, start: u64) {
        let shared = Arc::clone(&self.shared);
        self.turn_phones();
        let (listen, headphones) = (self.listen, &mut self.headphones);
        let sums = self.submasters.iter_mut().map(|s| &mut s.sound);
        for sum in sums.chain(self.keys.iter_mut().map(|key| &mut key.sound)) {
            for side in sum.first_mut(frames) {
                side.fill(0.0);
            }
        }
        for (place, (strip, said)) in self.strips.iter_mut().zip(&shared.strips).enumerate() {
            let Some(submaster) = self.submasters.get_mut(strip.submaster) else {
                continue;
            };
            let own = latency(&strip.inserts);
            said.latency.store(own, Relaxed);
            let after = latency(&submaster.inserts);
            // Behind the strip's fader.
            let heard = start.saturating_add_signed(after + self.plan.held(after));
            for (nth, (source, said)) in strip.sources.iter_mut().zip(&said.sources).enumerate() {
                for (side, channel) in source
                    .sound
                    .first_mut(frames)
                    .into_iter()
                    .zip(source.channels)
                {
                    let input = block.and_then(|block| block.input(channel).get(from..));
                    // An input the device does not have is silent.
                    let input = input.unwrap_or_default().iter();
                    let input = input.chain(core::iter::repeat(&0.0));
                    for (to, x) in side.iter_mut().zip(input) {
                        *to = *x;
                    }
                }
                if is_cut(source.sound.first(frames)) {
                    said.cut.store(true, Relaxed);
                }
                self.couple.hear((place, nth), source.sound.first(frames));
                let before = latency(&source.inserts);
                said.latency.store(before, Relaxed);
                let room = self.plan.room(before + own, after);
                let late = source.turn(heard.saturating_add_signed(before + own));
                let behind = listen.behind(Path::Source(place, nth));
                let around = Around {
                    frames,
                    heard: heard.saturating_add_signed(own),
                    said: &said.inserts,
                    broken: &shared.broken,
                    tap: behind.map(|behind| (behind, &mut *headphones)),
                };
                let input = (nth == strip.chosen).then_some(&mut strip.input);
                source.process(start, room - late, input, around);
                said.peak.add(highest(source.sound.first(frames)));
            }
            strip.choose(frames);
            let behind = listen.behind(Path::Strip(place));
            let around = Around {
                frames,
                heard,
                said: &said.inserts,
                broken: &shared.broken,
                tap: behind.map(|behind| (behind, &mut *headphones)),
            };
            around.run(&mut strip.inserts, &mut strip.sound, None);
            let levels = &said.levels;
            levels.before.add(highest(strip.sound.first(frames)));
            levels.after.add(add(
                strip.sound.first(frames),
                strip.sides.each_mut(),
                submaster.sound.first_mut(frames),
            ));
        }
        self.couple.give(frames);
        for side in self.stream.first_mut(frames) {
            side.fill(0.0);
        }
        for &place in &self.order {
            let Some(submaster) = self.submasters.get_mut(place) else {
                continue;
            };
            let own = latency(&submaster.inserts);
            let line = &mut submaster.line;
            line.set_wait(usize::try_from(self.plan.held(own)).unwrap_or(0));
            line.process(start, submaster.sound.first_mut(frames));
            amplify(submaster.sound.first_mut(frames), &mut submaster.lead);
            submaster.input.take(&submaster.sound, frames);
            let Some(said) = shared.submasters.get(place) else {
                continue;
            };
            let behind = listen.behind(Path::Submaster(place));
            let around = Around {
                frames,
                heard: start,
                said: &said.inserts,
                broken: &shared.broken,
                tap: behind.map(|behind| (behind, &mut *headphones)),
            };
            let key = self.keys.get(place).filter(|key| !key.of.is_empty());
            let key = key.map(|key| &key.sound);
            around.run(&mut submaster.inserts, &mut submaster.sound, key);
            for key in self.keys.iter_mut().filter(|key| key.of.contains(&place)) {
                let mut gains = [submaster.gain; 2];
                add(
                    submaster.sound.first(frames),
                    gains.each_mut(),
                    key.sound.first_mut(frames),
                );
            }
            let mut gains = [submaster.gain; 2];
            let peaks = add(
                submaster.sound.first(frames),
                gains.each_mut(),
                self.stream.first_mut(frames),
            );
            let [gain, _] = gains;
            submaster.gain = gain;
            said.latency.store(own, Relaxed);
            let before = highest(submaster.sound.first(frames));
            said.levels.before.add(before);
            said.levels.after.add(peaks);
        }
        shared
            .limiter
            .add(self.limiter.process(self.stream.first_mut(frames)));
        shared.stream.add(highest(self.stream.first(frames)));
        self.measure(frames);
        let heard = match self.listen {
            Tap::Stream => Some(&self.stream),
            Tap::Strip(strip) => self.strips.get(strip).map(|s| &s.sound),
            Tap::Submaster(submaster) => self.submasters.get(submaster).map(|s| &s.sound),
            // They have it already.
            Tap::Inside(..) => None,
        };
        if let Some(heard) = heard {
            self.headphones.take(heard, frames);
        }
        amplify(self.headphones.first_mut(frames), &mut self.phones);
        amplify(self.headphones.first_mut(frames), &mut self.level);
    }

    /// Takes the headphones to where they shall listen: down, over, up.
    fn turn_phones(&mut self) {
        if self.listen == self.listen_next {
            self.phones.set(1.0);
            self.level.set(self.level_next);
        } else if self.phones.value() == 0.0 {
            self.listen = self.listen_next;
            self.level.jump(self.level_next);
            self.phones.set(1.0);
        } else {
            self.phones.set(0.0);
        }
    }

    /// Hands the headphones to whoever listens to them on another thread.
    fn let_hear(&mut self, frames: usize) {
        if !self.shared.heard.load(Relaxed) {
            return;
        }
        let Ok(mut room) = self.ears.write_chunk(frames * 2) else {
            // The other thread is behind; it hears a gap, and nobody else does.
            Shared::count(&self.shared.unheard, frames as u64);
            return;
        };
        let sides = self.headphones.first(frames).into_iter();
        mesh(room.as_mut_slices().into(), 2, sides);
        room.commit_all();
    }

    /// Hands the sound that is measured to the thread that measures it, frame
    /// by frame: left and right of every strip and every submaster, the same as
    /// they come to their inserts, and the stream.
    fn measure(&mut self, frames: usize) {
        let sounds = measured(self.strips.len(), self.submasters.len());
        let Ok(mut room) = self.meters.write_chunk(frames * sounds * 2) else {
            // The other thread is behind; it measures what it gets.
            Shared::count(&self.shared.unmeasured, frames as u64);
            return;
        };
        let strips = self.strips.iter().map(|s| &s.sound);
        let submasters = self.submasters.iter().map(|s| &s.sound);
        let strip_inputs = self.strips.iter().map(|s| &s.input);
        let submaster_inputs = self.submasters.iter().map(|s| &s.input);
        let inputs = strip_inputs.chain(submaster_inputs);
        let all = strips.chain(submasters).chain(inputs).chain([&self.stream]);
        let sides = all.flat_map(|sound| sound.first(frames));
        mesh(room.as_mut_slices().into(), sounds * 2, sides);
        room.commit_all();
    }
}

impl Process for Engine {
    fn process(&mut self, block: &mut Block<'_>) {
        self.take_settings();
        let frames = block.frames();
        let start = block.start().or(self.next).unwrap_or(0);
        self.follow(start, block.start().is_some());
        let mut from = 0;
        while from < frames {
            let now = self.block.min(frames - from);
            self.compute(Some(block), from, now, start.saturating_add(from as u64));
            self.let_hear(now);
            for (outputs, sound) in [
                (STREAM_OUTPUTS, &self.stream),
                (LISTEN_OUTPUTS, &self.headphones),
            ] {
                for (output, side) in outputs.into_iter().zip(sound.first(now)) {
                    let to = block.output(output).get_mut(from..).unwrap_or_default();
                    for (to, x) in to.iter_mut().zip(side) {
                        *to = *x;
                    }
                }
            }
            from += now;
        }
        let next = start.saturating_add(frames as u64);
        self.next = Some(next);
        self.shared.time.store(next, Relaxed);
        Shared::count(&self.shared.blocks, 1);
    }
}
