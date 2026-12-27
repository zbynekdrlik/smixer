//! What the set says at a moment. Nothing here is made up: it is read from
//! what the engine told last.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use fohmixer_proto::meter::{live_value, post_fader};
use fohmixer_proto::volume::{FLOOR_DB, UNITY, value2db, volume_of};
use serde_json::Value;
use sx_proto::{
    Command, Desk, FADER_MIN_DB, Fader, LISTEN_OUTPUTS, STREAM_OUTPUTS, Sending, SoundValues,
    State, Values,
};

use super::set::{Failure, Is, Output, Set, Side, Sound};
use crate::engine::Told;

/// What the engine told last.
#[derive(Clone, Debug)]
pub(super) struct Moment {
    pub state: State,
    pub values: Values,
    /// What the device sends, in the order of its channels.
    pub sends: Vec<Sending>,
    /// When the engine was heard last.
    pub heard: Instant,
}

/// The volumes written last, and what they are in dB. fohmixer compares the
/// number that comes back with the one it wrote, and a fader's place worked
/// out from its dB is near it, but not the same.
#[derive(Debug, Default)]
pub(super) struct Written(HashMap<Fader, VecDeque<(f64, f64)>>);

/// As many as may be on their way at once.
const WRITTEN: usize = 8;

impl Written {
    pub fn remember(&mut self, fader: Fader, volume: f64, db: f64) {
        let last = self.0.entry(fader).or_default();
        last.push_front((volume, db));
        last.truncate(WRITTEN);
    }

    /// Where a fader stands at `db`, from 0 to 1.
    fn volume(&self, fader: &Fader, db: f64) -> f64 {
        let mut last = self.0.get(fader).into_iter().flatten();
        // The engine gives back the very number it was given.
        let written = last.find(|(_, is)| *is == db);
        written.map_or_else(|| place(db), |(volume, _)| *volume)
    }
}

/// What the engine is asked for so that a property says what was written, and
/// the volume to remember.
#[derive(Debug, PartialEq)]
pub(super) struct Change {
    pub command: Command,
    pub volume: Option<(Fader, f64, f64)>,
}

/// A fader's level in `state`, and whether it is muted.
fn fader_in(state: &State, fader: &Fader) -> Option<(f64, bool)> {
    match fader {
        Fader::Strip(id) => state.strips.get(id).map(|s| (s.fader_db, s.muted)),
        Fader::Submaster(id) => state.submasters.get(id).map(|s| (s.fader_db, s.muted)),
    }
}

/// What a volume, a pan or a mute says in `state`; nothing for what is not
/// there.
pub(super) fn stands(state: &State, written: &Written, is: &Is) -> Option<Value> {
    Some(match is {
        Is::Volume(Some(fader)) => {
            let (db, _) = fader_in(state, fader)?;
            written.volume(fader, db).into()
        }
        Is::Mute(fader) => fader_in(state, fader)?.1.into(),
        Is::Pan(Some(strip)) => state.strips.get(strip)?.pan.into(),
        _ => return None,
    })
}

impl Moment {
    /// What the engine told, and its desk; nothing while it does not play.
    pub fn of(told: Told) -> Option<(Desk, Self)> {
        told.server.engine?;
        let (heard, values) = told.values?;
        let moment = Self {
            state: told.state?,
            values,
            sends: told.status?.dante?.send,
            heard,
        };
        Some((told.desk?, moment))
    }

    /// Whether the engine has said nothing for a second, where it tells the
    /// levels 15 times. It is given up after five.
    pub fn hangs(&self) -> bool {
        self.heard.elapsed().as_secs() >= 1
    }

    /// A fader's level, and whether it is muted.
    fn fader(&self, fader: &Fader) -> (f64, bool) {
        // Without a word of the engine nothing is taken for silent.
        fader_in(&self.state, fader).unwrap_or((0.0, false))
    }

    fn pan(&self, strip: Option<&String>) -> f64 {
        let strip = strip.and_then(|id| self.state.strips.get(id));
        strip.map_or(0.0, |strip| strip.pan)
    }

    pub fn sound(&self, sound: Sound) -> SoundValues {
        let values = &self.values;
        match sound {
            Sound::Strip(place) => values.strips.get(place).map(|strip| strip.sound),
            Sound::Submaster(place) => values.submasters.get(place).copied(),
            Sound::Stream => Some(values.stream.sound),
        }
        .unwrap_or(SILENT)
    }

    /// A level on Live's scale. A muted fader shows the sound it holds back.
    fn level(&self, sound: Sound, side: Side, fader: Option<&Fader>) -> f64 {
        let sound = self.sound(sound);
        let (left, right) = match fader.map(|fader| (fader, self.fader(fader))) {
            Some((fader, (db, true))) => {
                let pan = self.pan(strip(fader));
                let [left, right] = sound.before.unwrap_or(SILENT.peak).map(tenths);
                post_fader(left, right, place(db), pan)
            }
            _ => sound.peak.map(|db| live_value(db.into())).into(),
        };
        match side {
            Side::Left => left,
            Side::Right => right,
            Side::Higher => left.max(right),
        }
    }

    /// The channels of an output: their numbers, from 1 on, and their labels.
    fn channels(&self, output: Output) -> Option<String> {
        let [left, right] = match output {
            Output::Stream => STREAM_OUTPUTS,
            Output::Headphones => LISTEN_OUTPUTS,
        };
        let labels = [self.sends.get(left)?, self.sends.get(right)?].map(|send| &send.label);
        Some(format!(
            "{}/{} {} {}",
            left + 1,
            right + 1,
            labels[0],
            labels[1]
        ))
    }

    /// What a property says.
    pub fn read(&self, set: &Set, written: &Written, is: &Is) -> Value {
        match is {
            Is::Fixed(value) => value.clone(),
            Is::Object(object) => object.map_or(Value::Null, |object| set.tell(object)),
            Is::Objects(objects) => objects.iter().map(|object| set.tell(*object)).collect(),
            Is::Volume(None) => UNITY.into(),
            Is::Volume(Some(fader)) => written.volume(fader, self.fader(fader).0).into(),
            Is::Pan(strip) => self.pan(strip.as_ref()).into(),
            Is::Mute(fader) => self.fader(fader).1.into(),
            Is::Level { sound, side, fader } => self.level(*sound, *side, fader.as_ref()).into(),
            Is::Leaves(output) => match self.channels(*output) {
                Some(_) => "Ext. Out".into(),
                None => "No Output".into(),
            },
            Is::Channels(output) => self.channels(*output).unwrap_or_default().into(),
        }
    }

    /// The text Live shows for a property; none for one that has no such text.
    pub fn text(&self, is: &Is) -> Option<String> {
        match is {
            Is::Volume(fader) => {
                let db = fader.as_ref().map_or(0.0, |fader| self.fader(fader).0);
                Some(volume_text(db))
            }
            Is::Pan(strip) => Some(pan_text(self.pan(strip.as_ref()))),
            _ => None,
        }
    }
}

const SILENT: SoundValues = SoundValues {
    peak: [sx_proto::SILENCE_DB; 2],
    before: None,
    loud: NOT_LOUD,
    input: NOT_LOUD,
};
const NOT_LOUD: sx_proto::Loud = sx_proto::Loud {
    momentary: None,
    short_term: None,
    voice: None,
};

/// Where a fader stands at `db`. From -18 dB up its way is a straight one, so
/// there the place is exact and 0 dB is where Live has it; below, fohmixer
/// looks for the place in steps.
pub(super) fn place(db: f64) -> f64 {
    if db >= -18.0 {
        ((db + 34.0) / 40.0).min(1.0)
    } else {
        volume_of(db)
    }
}

fn strip(fader: &Fader) -> Option<&String> {
    match fader {
        Fader::Strip(id) => Some(id),
        Fader::Submaster(_) => None,
    }
}

/// In tenths of a dB, as fohmixer counts.
pub(super) fn tenths(db: f32) -> i16 {
    (db * 10.0).round() as i16
}

/// As Live writes a level: three digits that count, and at most three behind
/// the point.
fn volume_text(db: f64) -> String {
    if db <= FLOOR_DB {
        return "-inf dB".into();
    }
    let digits = |text: &str| {
        let digits = text.chars().filter(char::is_ascii_digit);
        digits.skip_while(|digit| *digit == '0').count()
    };
    let mut texts = (0..=3).rev().map(|places| format!("{db:.places$}"));
    let text = texts.find(|text| digits(text) <= 3).unwrap_or_default();
    if digits(&text) == 0 {
        return "0.00 dB".into();
    }
    format!("{text} dB")
}

fn pan_text(pan: f64) -> String {
    match (pan.abs() * 50.0).round() {
        0.0 => "C".into(),
        amount => format!("{amount}{}", if pan < 0.0 { 'L' } else { 'R' }),
    }
}

/// How Live refuses a value.
fn refused(class: &'static str, why: impl Into<String>) -> Failure {
    Failure::new(class, "live error", why)
}

/// A number between `least` and 1.
fn number(value: &Value, least: f64) -> Result<f64, Failure> {
    let number = value.as_f64();
    let number = number.ok_or_else(|| refused("TypeError", "a number is needed"))?;
    if (least..=1.0).contains(&number) {
        Ok(number)
    } else {
        Err(refused("RuntimeError", "Invalid value"))
    }
}

/// What has to be done so that the property `name` says `value`.
pub(super) fn change(name: &str, is: &Is, value: &Value) -> Result<Change, Failure> {
    let no_fader = || refused("RuntimeError", "smixer has nothing to set there");
    match is {
        Is::Volume(fader) => {
            let volume = number(value, 0.0)?;
            let fader = fader.clone().ok_or_else(no_fader)?;
            let db = value2db(volume).max(FADER_MIN_DB);
            let command = Command::Fader {
                of: fader.clone(),
                db,
            };
            Ok(Change {
                command,
                volume: Some((fader, volume, db)),
            })
        }
        Is::Pan(strip) => {
            let pan = number(value, -1.0)?;
            let strip = strip.clone().ok_or_else(no_fader)?;
            Ok(Change {
                command: Command::Pan { strip, pan },
                volume: None,
            })
        }
        Is::Mute(fader) => {
            let muted = value.as_bool().or_else(|| Some(value.as_f64()? != 0.0));
            let muted = muted.ok_or_else(|| refused("TypeError", "a bool is needed"))?;
            let of = fader.clone();
            Ok(Change {
                command: Command::Mute { of, muted },
                volume: None,
            })
        }
        _ => {
            let why = format!("can't set attribute '{name}'");
            Err(refused("AttributeError", why))
        }
    }
}
