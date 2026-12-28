//! How strongly a sound comes to its devices, against what they were tuned for.

use std::collections::VecDeque;

use sx_proto::{
    ALONE_DB, AUTO_DB, HEARD_S, HISTORY_S, HallKind, POINT_LUFS, SILENCE_DB, SPILL_LU, TRIM_DB,
    Values,
};

/// So near to its point a sound is as it should be, in LU, as in fohmixer.
pub const FINE: f64 = 1.0;
/// What the stream is held to: whoever runs the service says which of the two
/// it is now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Aim {
    #[default]
    Speech,
    Music,
}

impl From<HallKind> for Aim {
    fn from(kind: HallKind) -> Self {
        match kind {
            HallKind::Speech => Self::Speech,
            HallKind::Music => Self::Music,
        }
    }
}

impl Aim {
    /// How loud the stream is meant to be, in LUFS. Music is as loud as the
    /// video service plays it.
    #[must_use]
    pub const fn lufs(self) -> f64 {
        match self {
            Self::Speech => -19.0,
            Self::Music => -14.0,
        }
    }
}

/// As the page rounds it, so near to a number is that number, in dB.
const ROUND_DB: f64 = 0.05;
/// The spring's room below the point and above it, in LU.
pub const ROOM: (f64, f64) = (-13.0, 9.0);
/// What is judged: so many values, and none of them older than so many.
const JUDGED: usize = 10;
const RECENT: usize = 45;
/// Fewer say nothing.
const LEAST: usize = 3;

/// Where a sound lies.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// The last three seconds, without the pauses of a voice; nothing in
    /// silence.
    pub now: Option<f64>,
    /// What it was in the last while: the one that a decision rests on.
    pub lately: Option<f64>,
    /// What its devices were tuned for; nothing until somebody says it.
    pub point: Option<f64>,
    /// What AUTO adds to the trim right now, in dB; nothing while it is off.
    pub auto: Option<f64>,
    /// The hall says that somebody speaks into this microphone and into no other.
    pub alone: bool,
    /// Whoever mixes in the hall sets how strong it is: nobody here has to do
    /// anything about it.
    pub led_by_hall: bool,
    /// It came with more than fits in the last minute.
    pub cut: bool,
    /// The engine is older than 0.9 and tells no strength.
    pub untold: bool,
}

/// What AUTO does about a sound that is off its point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auto {
    /// It is on its way.
    Goes,
    /// It does all it may.
    AtEnd,
    /// So soft a sound may be somebody else's.
    Rests,
}

impl Input {
    /// How far it was from the point lately, in LU: above nothing is too strong.
    #[must_use]
    pub fn off(&self) -> Option<f64> {
        Some(self.lately? - self.point?)
    }

    /// Whether somebody should do something.
    #[must_use]
    pub fn is_off(&self) -> bool {
        !self.led_by_hall && self.off().is_some_and(|off| off.abs() > FINE)
    }

    /// How much AUTO may add now, or take away, in dB. What it has added already
    /// stays when nobody says any more who speaks.
    #[must_use]
    pub fn most(&self) -> f64 {
        if self.alone {
            ALONE_DB
        } else {
            self.auto.unwrap_or_default().abs().max(AUTO_DB)
        }
    }

    /// What AUTO adds, when that is more than a voice alone explains: the
    /// microphone is another one, or its gain was changed.
    #[must_use]
    pub fn changed_by(&self) -> Option<f64> {
        self.auto.filter(|adds| adds.abs() >= AUTO_DB + ROUND_DB)
    }

    /// What AUTO does about it; nothing while it is off.
    #[must_use]
    pub fn auto_does(&self) -> Option<Auto> {
        let (adds, off) = (self.auto?, self.off()?);
        // As the engine tells it from what the others spill.
        let usual = adds.clamp(-AUTO_DB, AUTO_DB);
        Some(if !self.alone && off - usual < -SPILL_LU {
            Auto::Rests
        } else if adds.abs() > self.most() - ROUND_DB && adds * off < 0.0 {
            Auto::AtEnd
        } else {
            Auto::Goes
        })
    }

    /// Whether it needs a hand: it is off its point, and AUTO does not bring it
    /// there.
    #[must_use]
    pub fn needs_hand(&self) -> bool {
        self.is_off() && self.auto_does() != Some(Auto::Goes)
    }

    /// How far it is right now.
    #[must_use]
    pub fn off_now(&self) -> Option<f64> {
        Some(self.now? - self.point?)
    }

    /// The trim that brings it to the point, when it has `trim` now.
    #[must_use]
    pub fn mended(&self, trim: f64) -> Option<f64> {
        let trim = tenth(trim - self.off()?);
        Some(trim.clamp(TRIM_DB.0, TRIM_DB.1))
    }
}

/// What comes now, in words. Under the lowest point the engine takes a sound for a
/// pause, and nobody knows whether something soft is there.
#[must_use]
pub fn now(input: &Input) -> String {
    match input.now {
        _ if input.untold => "?".into(),
        Some(now) => number(now),
        None => format!("<{}", number(POINT_LUFS.0)),
    }
}

/// Whether the stream is as loud as it is meant to be, as the page rounds it.
#[must_use]
pub fn on_target(loud: f64, aim: Aim) -> bool {
    tenth(loud - aim.lufs()).abs() <= FINE
}

/// To a tenth: nobody hears less.
#[must_use]
pub fn tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// The loudness that a point can be: what it was lately.
#[must_use]
pub fn as_point(lufs: f64) -> f64 {
    tenth(lufs).clamp(POINT_LUFS.0, POINT_LUFS.1)
}

/// How loud a sound was in the last while, in the middle of what was heard:
/// a shout or a wrong word does not move it. Nothing after a long silence.
#[must_use]
pub fn lately(history: &VecDeque<Option<f32>>) -> Option<f64> {
    let heard = history.iter().rev().take(RECENT).flatten();
    let mut heard: Vec<f64> = heard.take(JUDGED).copied().map(f64::from).collect();
    if heard.len() < LEAST {
        return None;
    }
    heard.sort_by(f64::total_cmp);
    let half = heard.len() / 2;
    Some(if heard.len().is_multiple_of(2) {
        f64::midpoint(heard[half - 1], heard[half])
    } else {
        heard[half]
    })
}

/// Whether nothing was heard in all of it.
#[must_use]
pub fn is_silent(history: &VecDeque<Option<f32>>) -> bool {
    history.iter().all(Option::is_none)
}

/// The louder side of what the source `source` of the strip `strip` brings, in
/// dB: behind its trim, before the devices, the fader and the mute.
#[must_use]
pub fn arriving(values: &Values, strip: usize, source: usize) -> f64 {
    let sides = values.strips.get(strip);
    let sides = sides.and_then(|strip| strip.sources.get(source));
    // Of a mixer that is off nothing is told.
    let [left, right] = sides.copied().unwrap_or([SILENCE_DB; 2]);
    f64::from(left.max(right))
}

/// A loudness as it is told; nothing for silence.
#[must_use]
pub fn told(lufs: Option<f32>) -> Option<f64> {
    lufs.filter(|lufs| *lufs > SILENCE_DB).map(f64::from)
}

/// A loudness or a gain in words, with a real minus.
#[must_use]
pub fn number(value: f64) -> String {
    let value = tenth(value);
    // Not for "-0.0".
    let sign = if value < 0.0 { "\u{2212}" } else { "" };
    format!("{sign}{:.1}", value.abs())
}

/// The same with a plus.
#[must_use]
pub fn signed(value: f64) -> String {
    let words = number(value);
    if tenth(value) > 0.0 {
        format!("+{words}")
    } else {
        words
    }
}

/// Where something that is `off` LU from the point is on the spring's picture,
/// in percent from the left. What is further away stays at the edge.
#[must_use]
pub fn along(off: f64) -> f64 {
    (off.clamp(ROOM.0, ROOM.1) - ROOM.0) / (ROOM.1 - ROOM.0) * 100.0
}

/// The spring from the point to `off` LU, for a picture of 100 by 100.
#[must_use]
pub fn spring(off: f64) -> String {
    /// A turn of it for so much, in percent.
    const TURN: f64 = 4.5;
    let (from, to) = (along(0.0), along(off));
    let turns = ((to - from).abs() / TURN).floor();
    let mut line = format!("{from:.2},50");
    let mut nth = 1.0;
    // The first and the last piece are half a turn long.
    while nth <= turns {
        let x = from + (to - from) * (nth - 0.5) / turns;
        let y = if nth % 2.0 == 1.0 { 30 } else { 70 };
        line += &format!(" {x:.2},{y}");
        nth += 1.0;
    }
    line + &format!(" {to:.2},50")
}

/// How much of the picture of a history lies above its point, in LU.
pub const ABOVE: f64 = 12.0;
/// The same below.
pub const BELOW: f64 = 18.0;

/// Where a loudness is in the picture of a history around `middle`, from the top
/// in percent.
#[must_use]
pub fn down(lufs: f64, middle: f64) -> f64 {
    ((middle + ABOVE - lufs) / (ABOVE + BELOW) * 100.0).clamp(0.0, 100.0)
}

/// The lines of a history around `middle` with `trim` added to it, for a picture
/// of 100 by 100: the newest value is at the right edge, and a silence is a gap.
#[must_use]
pub fn lines(history: &VecDeque<Option<f32>>, trim: f64, middle: f64) -> String {
    let steps = f64::from(HISTORY_S / HEARD_S - 1);
    let mut path = String::new();
    let mut open = false;
    for (age, value) in history.iter().rev().enumerate() {
        let Some(value) = value else {
            open = false;
            continue;
        };
        let x = 100.0 - age as f64 / steps * 100.0;
        let y = down(f64::from(*value) + trim, middle);
        let to = if open { 'L' } else { 'M' };
        path += &format!("{to}{x:.2} {y:.2}");
        // A lone value is a dot.
        if !open {
            path += "h0";
        }
        open = true;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(lately: f64, point: Option<f64>) -> Input {
        Input {
            now: Some(-20.0),
            lately: Some(lately),
            point,
            ..Input::default()
        }
    }

    #[test]
    fn what_comes_in_is_the_louder_side_of_that_source() {
        let sources = vec![[-30.0, -18.5], [-6.0, -50.0]];
        let strip = sx_proto::StripValues {
            sources,
            ..Default::default()
        };
        let values = Values {
            strips: vec![Default::default(), strip],
            ..Default::default()
        };
        assert_eq!(arriving(&values, 1, 0), -18.5);
        assert_eq!(arriving(&values, 1, 1), -6.0);
        // Nothing is told: that is silence and not full scale.
        for (strip, source) in [(1, 2), (0, 0), (2, 0)] {
            assert_eq!(arriving(&values, strip, source), -120.0);
        }
    }

    #[test]
    fn what_the_hall_leads_needs_nobody_here() {
        let weak = input(-29.4, Some(-23.0));
        assert!(weak.is_off() && weak.needs_hand());
        let led = Input {
            led_by_hall: true,
            ..weak
        };
        assert!(!led.is_off() && !led.needs_hand());
        assert_eq!(led.off(), weak.off());
    }

    #[test]
    fn what_comes_now_is_a_number_or_why_not() {
        let mut input = input(-29.4, None);
        assert_eq!(now(&input), "\u{2212}20.0");
        input.now = None;
        assert_eq!(now(&input), "<\u{2212}40.0");
        input.untold = true;
        assert_eq!(now(&input), "?");
    }

    #[test]
    fn what_is_off_the_point_can_be_mended() {
        let weak = input(-29.4, Some(-23.0));
        assert!((weak.off().unwrap() + 6.4).abs() < 1e-9);
        assert!(weak.is_off());
        assert_eq!(weak.off_now(), Some(3.0));
        assert_eq!(weak.mended(14.0), Some(20.4));
        assert_eq!(weak.mended(38.0), Some(40.0));
        for (lately, off) in [(-24.0, false), (-22.0, false), (-21.9, true), (-24.1, true)] {
            assert_eq!(input(lately, Some(-23.0)).is_off(), off, "{lately}");
        }
        // Nobody knows where it should be, or it says nothing.
        let unknown = input(-29.4, None);
        assert_eq!((unknown.off(), unknown.mended(0.0)), (None, None));
        assert!(!unknown.is_off());
        assert_eq!(unknown.off_now(), None);
        let silent = Input {
            lately: None,
            ..weak
        };
        assert!(!silent.is_off());
    }

    #[test]
    fn auto_needs_a_hand_where_it_can_do_no_more() {
        let does = |lately, auto| {
            let input = Input {
                auto,
                ..input(lately, Some(-23.0))
            };
            (input.auto_does(), input.needs_hand())
        };
        assert_eq!(does(-26.0, None), (None, true));
        assert_eq!(does(-23.5, None), (None, false));
        assert_eq!(does(-26.0, Some(0.0)), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, Some(5.9)), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, Some(6.0)), (Some(Auto::AtEnd), true));
        assert_eq!(does(-20.0, Some(-6.0)), (Some(Auto::AtEnd), true));
        // It has added enough, and it is on its way back.
        assert_eq!(does(-20.0, Some(6.0)), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, Some(-6.0)), (Some(Auto::Goes), false));
        assert_eq!(does(-23.5, Some(6.0)), (Some(Auto::AtEnd), false));
        // It is where it should be.
        assert_eq!(does(-23.0, Some(6.0)), (Some(Auto::Goes), false));
        assert_eq!(does(-23.0, Some(-6.0)), (Some(Auto::Goes), false));
        // As the page rounds it, this is not yet the end.
        assert_eq!(does(-26.0, Some(5.95)), (Some(Auto::Goes), false));
        // Ten under the point without what AUTO adds.
        assert_eq!(does(-31.0, Some(2.0)), (Some(Auto::Goes), false));
        assert_eq!(does(-31.1, Some(2.0)), (Some(Auto::Rests), true));
        let silent = Input {
            lately: None,
            auto: Some(1.0),
            ..input(0.0, Some(-23.0))
        };
        assert_eq!((silent.auto_does(), silent.needs_hand()), (None, false));
    }

    #[test]
    fn alone_auto_goes_farther_and_never_rests() {
        let does = |lately, auto| {
            let input = Input {
                auto: Some(auto),
                alone: true,
                ..input(lately, Some(-23.0))
            };
            (input.auto_does(), input.needs_hand())
        };
        assert_eq!(does(-38.0, 0.0), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, 12.0), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, 19.95), (Some(Auto::Goes), false));
        assert_eq!(does(-26.0, 20.0), (Some(Auto::AtEnd), true));
    }

    #[test]
    fn what_auto_gave_a_changed_microphone_it_goes_on_holding() {
        let with = |lately, auto| Input {
            auto: Some(auto),
            ..input(lately, Some(-23.0))
        };
        assert_eq!(
            [0.0, 5.0, 15.0, -9.0].map(|auto| with(-23.0, auto).most()),
            [6.0, 6.0, 15.0, 9.0]
        );
        let alone = Input {
            alone: true,
            ..with(-23.0, 15.0)
        };
        assert_eq!(alone.most(), 20.0);
        let does = |lately, auto| with(lately, auto).auto_does();
        // On its point, too loud, and too soft for more.
        assert_eq!(does(-23.0, 15.0), Some(Auto::Goes));
        assert_eq!(does(-20.0, 15.0), Some(Auto::Goes));
        assert_eq!(does(-26.0, 15.0), Some(Auto::AtEnd));
        // What it hears of others is 10 under the point without the first six.
        assert_eq!(does(-27.0, 15.0), Some(Auto::AtEnd));
        assert_eq!(does(-27.1, 15.0), Some(Auto::Rests));
    }

    #[test]
    fn what_no_voice_explains_is_a_changed_microphone() {
        let by = |auto| Input {
            auto,
            ..Input::default()
        };
        for (auto, wanted) in [
            (None, None),
            (Some(6.0), None),
            (Some(-6.04), None),
            (Some(6.1), Some(6.1)),
            (Some(-12.0), Some(-12.0)),
        ] {
            assert_eq!(by(auto).changed_by(), wanted);
        }
    }

    #[test]
    fn a_point_can_be_kept_as_it_is_heard() {
        assert_eq!([-23.04, 3.0, -99.0].map(as_point), [-23.0, 0.0, -40.0]);
    }

    #[test]
    fn a_single_shout_does_not_count_and_a_long_silence_says_nothing() {
        let of = |values: &[Option<f32>]| lately(&values.iter().copied().collect());
        let some = |value: f32| Some(value);
        assert_eq!(of(&[]), None);
        assert!(is_silent(&[None, None].into()));
        assert!(!is_silent(&[None, some(-60.0)].into()));
        assert_eq!(of(&[some(-20.0), None, some(-22.0)]), None);
        assert_eq!(
            of(&[some(-20.0), None, some(-2.0), some(-22.0)]),
            Some(-20.0)
        );
        assert_eq!(
            of(&[some(-20.0), some(-22.0), some(-23.0), some(-2.0)]),
            Some(-21.0)
        );
        // The last ten that were heard.
        let mut long: Vec<_> = (0..20).map(|nth| some(-(nth as f32))).collect();
        assert_eq!(of(&long), Some(-14.5));
        long.extend([None; 35]);
        assert_eq!(of(&long), Some(-14.5));
        long.extend([None; 7]);
        assert_eq!(of(&long), Some(-18.0));
        long.push(None);
        assert_eq!(of(&long), None);
    }

    #[test]
    fn the_stream_is_on_its_target_within_a_unit_of_it() {
        for (loud, on) in [
            (-14.0, true),
            (-15.04, true),
            (-15.06, false),
            (-12.96, true),
            (-12.94, false),
            (-21.1, false),
            (14.0, false),
        ] {
            assert_eq!(on_target(loud, Aim::Music), on, "{loud}");
            // Speech is five units softer.
            assert_eq!(on_target(loud - 5.0, Aim::Speech), on, "{loud}");
        }
        for (kind, aim) in [
            (HallKind::Speech, Aim::Speech),
            (HallKind::Music, Aim::Music),
        ] {
            assert_eq!(Aim::from(kind), aim);
        }
    }

    #[test]
    fn silence_is_no_number() {
        assert_eq!(told(Some(-23.5)), Some(-23.5));
        assert_eq!([told(Some(-120.0)), told(None)], [None, None]);
        let numbers = [-23.04, 0.0, -0.04, 5.55].map(number);
        assert_eq!(numbers, ["\u{2212}23.0", "0.0", "0.0", "5.6"]);
        let signed = [6.4, -3.8, 0.04, -0.04].map(signed);
        assert_eq!(signed, ["+6.4", "\u{2212}3.8", "0.0", "0.0"]);
    }

    #[test]
    fn a_spring_reaches_from_the_point_to_the_sound() {
        assert_eq!(
            [-13.0, 9.0, -40.0, 40.0].map(along),
            [0.0, 100.0, 0.0, 100.0]
        );
        assert!((along(0.0) - 59.09).abs() < 0.01);
        assert_eq!(spring(0.0), "59.09,50 59.09,50");
        // Three turns of 4.5 % for 3 LU, which are 13.6 %.
        assert_eq!(spring(-3.0), "59.09,50 56.82,30 52.27,70 47.73,30 45.45,50");
        assert_eq!(spring(1.5), "59.09,50 62.50,30 65.91,50");
    }

    #[test]
    fn a_history_is_drawn_from_its_newest_value_back() {
        assert_eq!(
            [-11.0, -23.0, -41.0].map(|l| down(l, -23.0)),
            [0.0, 40.0, 100.0]
        );
        assert_eq!([0.0, -90.0].map(|l| down(l, -23.0)), [0.0, 100.0]);
        let history = [Some(-30.0), None, Some(-26.0), Some(-23.0)].into();
        assert_eq!(
            lines(&history, 0.0, -23.0),
            "M100.00 40.00h0L99.67 50.00M99.00 63.33h0"
        );
        assert_eq!(
            lines(&history, 3.0, -23.0),
            "M100.00 30.00h0L99.67 40.00M99.00 53.33h0"
        );
        assert_eq!(lines(&VecDeque::new(), 0.0, -23.0), "");
        let whole = [Some(-23.0); 300].into();
        assert!(lines(&whole, 0.0, -23.0).ends_with("L0.00 40.00"));
    }
}
