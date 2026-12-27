//! The mastering of a group on one page: whose plug-ins are on the way of its
//! sounds, what they learned from, and how loud the group was lately.

use std::collections::VecDeque;

use sx_proto::{Desk, InsertView, LessonState, LessonStatus, Place, PluginId, SubmasterView};

use super::input::number;
use super::short;

/// So far from what a plug-in learned from the sound may be, in LU.
pub const NEAR: f64 = 2.0;
/// So many seconds of the loudness are shown.
pub const SHOWN_S: f64 = 30.0;
/// Looks at it are not farther apart than this, in seconds.
const GAP_S: f64 = 1.0;
/// The loudness at the lower and the upper edge of that picture, in LUFS.
pub const EDGES: (f64, f64) = (-60.0, 0.0);

/// What a plug-in is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Equaliser,
    Sibilants,
    Compressor,
    Limiter,
    Other,
}

impl Kind {
    /// By the plug-in's name.
    #[must_use]
    pub fn of(name: &str) -> Self {
        let name = name.to_lowercase();
        let has = |word| name.contains(word);
        if has("deess") {
            Self::Sibilants
        } else if has("limit") {
            Self::Limiter
        } else if has("comp") {
            Self::Compressor
        } else if has("eq") {
            Self::Equaliser
        } else {
            Self::Other
        }
    }
}

/// A plug-in on the way of a group's sounds.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub plugin: PluginId,
    /// The place of its chain among all inserts.
    pub nth: usize,
    /// How many plug-ins share its chain, and so its switch, its window and
    /// what is measured of it.
    pub shares: usize,
    pub name: String,
    pub kind: Kind,
    /// Whose sound it works on: a strip by its place, or the whole group.
    pub strip: Option<usize>,
    pub whose: String,
}

/// The groups with plug-ins on the way of their sounds, by their places.
#[must_use]
pub fn groups(desk: &Desk) -> Vec<usize> {
    let all = 0..desk.submasters.len();
    all.filter(|nth| !cards(desk, *nth).is_empty()).collect()
}

/// The group that is shown: the one that was asked for, or else the first one.
#[must_use]
pub fn group<'a>(desk: &'a Desk, asked: Option<&str>) -> Option<(usize, &'a SubmasterView)> {
    let groups = groups(desk);
    let is_asked = |nth: &&usize| Some(&*desk.submasters[**nth].id) == asked;
    let nth = *groups.iter().find(is_asked).or(groups.first())?;
    Some((nth, &desk.submasters[nth]))
}

/// The plug-ins on the way of the sounds of the group `group`, in the order the
/// sound goes through them.
#[must_use]
pub fn cards(desk: &Desk, group: usize) -> Vec<Card> {
    let Some(group) = desk.submasters.get(group) else {
        return Vec::new();
    };
    // Whose they are, if they are on the way.
    let owner = |at: &Place| match at {
        Place::Submaster(id) => (*id == group.id).then(|| (None, group.name.clone())),
        Place::Strip(id) | Place::Source { strip: id, .. } => {
            let nth = desk.strips.iter().position(|strip| strip.id == *id)?;
            let strip = &desk.strips[nth];
            (strip.submaster == group.id).then(|| (Some(nth), strip.name.clone()))
        }
    };
    let inserts = desk.all_inserts().enumerate();
    let cards = inserts.filter_map(|(nth, (insert, view))| {
        let InsertView::Plugins { names } = view else {
            return None;
        };
        let (strip, whose) = owner(&insert.at)?;
        let cards = names.iter().enumerate().map(move |(plugin, name)| Card {
            plugin: PluginId {
                insert: insert.clone(),
                plugin,
            },
            nth,
            shares: names.len(),
            name: short(name),
            kind: Kind::of(name),
            strip,
            whose: whose.clone(),
        });
        Some(cards)
    });
    cards.flatten().collect()
}

/// The lesson of a plug-in, if it learns or has just learned.
#[must_use]
pub fn lesson<'a>(lessons: &'a [LessonStatus], plugin: &PluginId) -> Option<&'a LessonStatus> {
    lessons.iter().find(|lesson| lesson.plugin == *plugin)
}

/// Whether somebody still learns.
#[must_use]
pub fn learns(lessons: &[LessonStatus]) -> bool {
    let is_through = |state| matches!(state, LessonState::Learned | LessonState::Failed);
    lessons.iter().any(|lesson| !is_through(lesson.state))
}

/// How far the lessons are, in percent.
#[must_use]
pub fn progress(lessons: &[LessonStatus]) -> f64 {
    let done = lessons.iter().map(|lesson| match lesson.state {
        LessonState::Loads => 0.0,
        LessonState::Waits => 0.2,
        LessonState::Learns => 0.6,
        LessonState::Learned | LessonState::Failed => 1.0,
    });
    done.sum::<f64>() / lessons.len().max(1) as f64 * 100.0
}

/// The chain that a page may show small windows of: those of one chain cannot
/// be open together, so only its first plug-in has a picture.
#[must_use]
pub fn has_picture(card: &Card) -> bool {
    card.plugin.plugin == 0
}

/// What was seen in the last while, each with its time in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Times<T>(VecDeque<(f64, T)>);

impl<T> Default for Times<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T> Times<T> {
    /// Takes in what is seen at `at`, and lets go of what is older than `kept_s`.
    pub fn add(&mut self, at: f64, seen: T, kept_s: f64) {
        self.0.push_back((at, seen));
        while self.0.front().is_some_and(|it| it.0 < at - kept_s) {
            self.0.pop_front();
        }
    }
}

/// The line of what was seen for a picture of 100 by 100, `shown_s` wide: now is
/// at the right. `height` is where it lies, from above; nothing is a gap.
#[must_use]
pub fn line<T>(times: &Times<T>, shown_s: f64, height: impl Fn(&T) -> Option<f64>) -> String {
    let Some((now, _)) = times.0.back() else {
        return String::new();
    };
    let mut line = String::new();
    let mut is_open = false;
    for (at, seen) in &times.0 {
        let Some(height) = height(seen) else {
            is_open = false;
            continue;
        };
        let x = 100.0 - (now - at) / shown_s * 100.0;
        let step = if is_open { "L" } else { "M" };
        line += &format!("{step}{x:.2},{height:.2} ");
        is_open = true;
    }
    line
}

/// How loud a group was in the last while, before its devices and behind them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lately {
    /// The loudness before and behind, and the highest level.
    looks: Times<([Option<f64>; 2], f64)>,
}

impl Lately {
    /// At the time `at` it is so loud.
    pub fn add(&mut self, at: f64, loud: [Option<f64>; 2], peak: f64) {
        self.looks.add(at, (loud, peak), SHOWN_S);
    }

    /// The highest level behind the devices, in dB; nothing before any sound.
    #[must_use]
    pub fn peak(&self) -> Option<f64> {
        let peaks = self.looks.0.iter().map(|(_, (_, peak))| *peak);
        peaks.max_by(f64::total_cmp).filter(|peak| *peak > EDGES.0)
    }

    /// By how many LU the devices make it louder: in the middle of what was
    /// heard.
    #[must_use]
    pub fn added(&self) -> Option<f64> {
        let both = self.looks.0.iter().filter_map(|(_, (loud, _))| {
            let [before, behind] = *loud;
            Some(behind? - before?)
        });
        let mut both: Vec<f64> = both.collect();
        both.sort_by(f64::total_cmp);
        both.get(both.len() / 2).copied()
    }

    /// What the lines say at `at`, from 0 at the left to 1, which is now.
    #[must_use]
    pub fn says(&self, at: f64) -> Option<String> {
        let ago = (1.0 - at.clamp(0.0, 1.0)) * SHOWN_S;
        let then = self.looks.0.back()?.0 - ago;
        let looks = self.looks.0.iter();
        let near = looks.min_by(|a, b| (a.0 - then).abs().total_cmp(&(b.0 - then).abs()))?;
        let (_, (loud, _)) = near;
        // Before the first look there is nothing to tell.
        if (near.0 - then).abs() > GAP_S {
            return None;
        }
        let [before, behind] = loud.map(|loud| loud.map_or("\u{2013}".into(), number));
        let when = match ago.round() {
            0.0 => "teraz".into(),
            ago => format!("\u{2212}{ago} s"),
        };
        Some(format!("{when}: pred {before}, po {behind} LUFS"))
    }

    /// The line of one side for a picture of 100 by 100: now is at the right,
    /// and a pause is a gap.
    #[must_use]
    pub fn line(&self, side: usize) -> String {
        line(&self.looks, SHOWN_S, |(loud, _)| {
            loud.get(side).copied().flatten().map(height)
        })
    }
}

/// Where a loudness lies in that picture, in percent from above.
#[must_use]
pub fn height(lufs: f64) -> f64 {
    from_above(lufs, EDGES)
}

/// Where a value lies between the lower and the upper edge of a picture, in
/// percent from above.
#[must_use]
pub fn from_above(value: f64, (low, high): (f64, f64)) -> f64 {
    (high - value.clamp(low, high)) / (high - low) * 100.0
}

#[cfg(test)]
mod tests {
    use super::super::tests::desk;
    use super::*;
    use sx_proto::InsertId;

    #[test]
    fn a_groups_plug_ins_stand_in_the_order_of_the_sound() {
        let mut desk = desk();
        desk.strips[0].name = "VOICE".into();
        desk.submasters[0].name = "SPEECH".into();
        desk.submasters.push(SubmasterView {
            id: "room".into(),
            ..SubmasterView::default()
        });
        assert_eq!(groups(&desk), [0]);
        let cards = cards(&desk, 0);
        let told = cards.iter().map(|card| {
            (
                &*card.name,
                card.kind,
                &*card.whose,
                card.strip,
                card.shares,
            )
        });
        assert_eq!(
            told.collect::<Vec<_>>(),
            [
                ("deess", Kind::Sibilants, "VOICE", Some(0), 1),
                ("EQ 4", Kind::Equaliser, "VOICE", Some(0), 1),
                ("comp 2", Kind::Compressor, "SPEECH", None, 2),
                ("limit", Kind::Limiter, "SPEECH", None, 2),
            ]
        );
        let places: Vec<_> = cards.iter().map(|it| (it.nth, it.plugin.plugin)).collect();
        assert_eq!(places, [(0, 0), (1, 0), (2, 0), (2, 1)]);
        let pictures = cards.iter().map(has_picture);
        assert_eq!(pictures.collect::<Vec<_>>(), [true, true, true, false]);
        assert_eq!(super::cards(&desk, 1), []);
        assert_eq!(super::cards(&desk, 2), []);
    }

    #[test]
    fn the_group_that_was_asked_for_is_shown_if_there_is_something_to_see() {
        let mut desk = desk();
        let mut second = desk.submasters[0].clone();
        second.id = "band".into();
        desk.submasters.push(second);
        desk.submasters.insert(0, SubmasterView::default());
        let shown = |asked| group(&desk, asked).map(|(nth, group)| (nth, &*group.id));
        assert_eq!(shown(Some("band")), Some((2, "band")));
        for asked in [None, Some(""), Some("gone")] {
            assert_eq!(shown(asked), Some((1, "speech")));
        }
        assert_eq!(group(&Desk::default(), None), None);
    }

    #[test]
    fn it_is_known_how_far_the_lessons_are() {
        let lesson_of = |plugin, state| LessonStatus {
            plugin: PluginId {
                insert: InsertId {
                    at: Place::Submaster("speech".into()),
                    nth: 0,
                },
                plugin,
            },
            state,
            lufs: None,
            problem: None,
            changes: Vec::new(),
        };
        let both = |one, two| [lesson_of(0, one), lesson_of(1, two)];
        let lessons = both(LessonState::Loads, LessonState::Loads);
        assert!(learns(&lessons) && progress(&lessons) == 0.0);
        let lessons = both(LessonState::Learned, LessonState::Learns);
        assert!(learns(&lessons));
        assert_eq!(progress(&lessons), 80.0);
        let lessons = both(LessonState::Learned, LessonState::Failed);
        assert!(!learns(&lessons));
        assert_eq!(progress(&lessons), 100.0);
        assert!(!learns(&[]) && progress(&[]) == 0.0);
        assert_eq!(lesson(&lessons, &lessons[1].plugin), Some(&lessons[1]));
        assert_eq!(lesson(&lessons[..1], &lessons[1].plugin), None);
    }

    #[test]
    fn the_last_half_minute_is_a_line_with_gaps() {
        let mut lately = Lately::default();
        assert_eq!((lately.line(0), lately.peak()), (String::new(), None));
        lately.add(8.0, [None; 2], EDGES.0);
        assert_eq!(lately.peak(), None);
        lately.add(9.0, [Some(-10.0); 2], -1.0);
        lately.add(10.0, [Some(-30.0), Some(-24.0)], -80.0);
        lately.add(25.0, [None, None], -70.0);
        assert_eq!(lately.added(), Some(6.0));
        assert_eq!(lately.peak(), Some(-1.0));
        lately.add(39.5, [Some(-30.0), None], -12.0);
        lately.add(40.0, [Some(-90.0), Some(-3.0)], -9.0);
        // What is older is forgotten.
        assert_eq!(lately.peak(), Some(-9.0));
        let said = |at| lately.says(at);
        for now in [1.0, 2.0, 1.0 - 0.2 / 30.0] {
            let now = said(now);
            assert_eq!(
                now.as_deref(),
                Some("teraz: pred \u{2212}90.0, po \u{2212}3.0 LUFS")
            );
        }
        assert_eq!(
            said(0.0).as_deref(),
            Some("\u{2212}30 s: pred \u{2212}30.0, po \u{2212}24.0 LUFS")
        );
        // Of a second before the gap it is still told, and no longer of more.
        assert_eq!(
            said(16.0 / 30.0).unwrap(),
            "\u{2212}14 s: pred \u{2013}, po \u{2013} LUFS"
        );
        assert_eq!(said(17.0 / 30.0), None);
        assert_eq!(Lately::default().says(1.0), None);
        assert_eq!(lately.line(0), "M0.00,50.00 M98.33,50.00 L100.00,100.00 ");
        assert_eq!(lately.line(1), "M0.00,40.00 M100.00,5.00 ");
        assert_eq!(lately.added(), Some(87.0));
    }
}
