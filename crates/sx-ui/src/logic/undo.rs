//! Back to how it was: for every change that was made on this page, what takes
//! it back.

use sx_proto::{Command, Desk, Fader, State};

use super::mix::SAME_DB;
use super::{chain, device};

/// Changes of the same thing with less time between them are one, in
/// milliseconds: a slider makes many on its way.
const ONE_MOVE: f64 = 1_500.0;
/// So many are kept.
const KEPT: usize = 100;

/// What sets the thing that `command` is about to what it is now; nothing for
/// what is no change of the sound.
#[must_use]
pub fn back(
    desk: &Desk,
    state: &State,
    status: Option<&sx_proto::Status>,
    command: &Command,
) -> Option<Command> {
    let trim_or_late = |strip: &str, source: &str| {
        let strip = desk.strips.iter().find(|one| one.id == strip)?;
        strip.sources.iter().find(|one| one.id == source)
    };
    let of = |of: &Fader| match of {
        Fader::Strip(id) => {
            let set = state.strips.get(id);
            set.map(|set| (set.muted, set.point_lufs))
        }
        Fader::Submaster(id) => {
            let set = state.submasters.get(id);
            set.map(|set| (set.muted, set.point_lufs))
        }
    };
    let fader_db = |of: &Fader| match of {
        Fader::Strip(id) => state.strips.get(id).map(|set| set.fader_db),
        Fader::Submaster(id) => state.submasters.get(id).map(|set| set.fader_db),
    };
    Some(match command {
        Command::Mute { of: fader, .. } => Command::Mute {
            of: fader.clone(),
            muted: of(fader)?.0,
        },
        Command::Point { of: fader, .. } => Command::Point {
            of: fader.clone(),
            lufs: of(fader)?.1,
        },
        Command::Choose { strip, .. } => Command::Choose {
            strip: strip.clone(),
            source: state.strips.get(strip)?.source.clone(),
        },
        Command::Trim { strip, source, .. } => Command::Trim {
            strip: strip.clone(),
            source: source.clone(),
            db: state.trim_db(strip, trim_or_late(strip, source)?),
        },
        // Nothing jumps: what it added is part of the trim then.
        Command::Auto { strip, .. } => Command::Auto {
            strip: strip.clone(),
            on: state.strips.get(strip)?.auto,
        },
        Command::Hold { submaster, .. } => Command::Hold {
            submaster: submaster.clone(),
            on: !state.submasters.get(submaster)?.by_hand,
        },
        Command::Late { strip, source, .. } => Command::Late {
            strip: strip.clone(),
            source: source.clone(),
            ms: state.late_ms(strip, trim_or_late(strip, source)?),
        },
        Command::Plugins { insert, .. } => Command::Plugins {
            insert: insert.clone(),
            on: chain(status?, insert)?.state != sx_proto::ChainState::Off,
        },
        Command::Device { insert, .. } => {
            let view = desk.inserts(&insert.at).get(insert.nth)?;
            let (settings, on) = device(state, insert, view)?;
            Command::Device {
                insert: insert.clone(),
                settings,
                on,
            }
        }
        Command::Fader { of: fader, .. } => Command::Fader {
            of: fader.clone(),
            db: fader_db(fader)?,
        },
        // These are moved in fohmixer.
        Command::Pan { .. }
        | Command::Glide { .. }
        | Command::AtOnce { .. }
        | Command::Listen { .. }
        | Command::MeasureAgain
        | Command::SaveTuning
        | Command::Compare { .. }
        | Command::UseSaved
        | Command::Learn { .. }
        | Command::EndLearning { .. }
        | Command::FindLag { .. }
        | Command::EndLag
        | Command::Window { .. }
        | Command::Power { .. }
        | Command::End => return None,
    })
}

/// Whether what `set` brought about is still so. Only what several people work
/// at is looked at: a trim or a delay also changes when AUTO takes it over, and
/// is taken back all the same.
#[must_use]
pub fn is_left(desk: &Desk, state: &State, set: &Command) -> bool {
    match (set, back(desk, state, None, set)) {
        (Command::Fader { db, .. }, Some(Command::Fader { db: now, .. })) => {
            (db - now).abs() < SAME_DB
        }
        (Command::Mute { .. } | Command::Choose { .. } | Command::Hold { .. }, Some(now)) => {
            *set == now
        }
        _ => true,
    }
}

/// Whether two changes are about the same thing.
fn same(one: &Command, other: &Command) -> bool {
    match (one, other) {
        (Command::Point { of: a, .. }, Command::Point { of: b, .. })
        | (Command::Fader { of: a, .. }, Command::Fader { of: b, .. }) => a == b,
        (
            Command::Trim {
                strip: a,
                source: x,
                ..
            },
            Command::Trim {
                strip: b,
                source: y,
                ..
            },
        )
        | (
            Command::Late {
                strip: a,
                source: x,
                ..
            },
            Command::Late {
                strip: b,
                source: y,
                ..
            },
        ) => (a, x) == (b, y),
        // Out and in again is a comparison, not a move on the way.
        (
            Command::Device {
                insert: a, on: x, ..
            },
            Command::Device {
                insert: b, on: y, ..
            },
        ) => (a, x) == (b, y),
        _ => false,
    }
}

/// Whether it is a step of a slider that has nothing to do with any other thing.
fn is_slider(command: &Command) -> bool {
    matches!(
        command,
        Command::Fader { .. } | Command::Trim { .. } | Command::Point { .. } | Command::Late { .. }
    )
}

/// A change that was made here.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// What it was.
    pub set: Command,
    /// What takes it back.
    pub back: Command,
}

/// The changes made here, the newest last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Undo {
    changes: Vec<(Change, f64)>,
    /// So many are to be taken back already, and wait for their turn.
    asked: usize,
    /// The start of the engine they were made in, and how often the saved tuning
    /// had taken the place of the one of now by then.
    of: Option<(String, u64)>,
}

impl Undo {
    /// The engine says how often the saved tuning took the place of the one of
    /// now: what was changed before the last time cannot be taken back any more,
    /// also when this page was away then.
    pub fn follow(&mut self, run: &str, used: u64) {
        let now = (run, used);
        let was = self.of.as_ref().map(|(run, used)| (&**run, *used));
        if was == Some(now) {
            return;
        }
        if was.is_some() {
            self.changes.clear();
        }
        self.of = Some((run.to_owned(), used));
    }

    /// Something was changed at `now`, in milliseconds.
    pub fn did(&mut self, change: Change, now: f64) {
        for (last, at) in self.changes.iter_mut().rev() {
            if same(&last.back, &change.back) {
                if now - *at < ONE_MOVE {
                    last.set = change.set;
                    *at = now;
                    return;
                }
                break;
            }
            // Another finger moves another one meanwhile: their steps come in turn.
            if !is_slider(&last.back) {
                break;
            }
        }
        if self.changes.len() == KEPT {
            self.changes.remove(0);
        }
        self.changes.push((change, now));
    }

    /// Whether there is nothing to ask for any more.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.len() <= self.asked
    }

    /// The last change is to be taken back, as soon as it can be.
    pub fn ask(&mut self) {
        self.asked += 1;
    }

    /// The last change, which was asked for; it is no longer among them then.
    pub fn take(&mut self) -> Option<Change> {
        self.asked = self.asked.saturating_sub(1);
        self.changes.pop().map(|(change, _)| change)
    }

    /// Taking it back failed: it can be tried again.
    pub fn keep(&mut self, change: Change) {
        self.changes.push((change, f64::NEG_INFINITY));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{desk, state, status};
    use super::*;
    use sx_proto::{
        CompressorSettings, DeviceSettings, InsertId, InsertView, Listen, Place, SubmasterState,
    };

    fn strip() -> Fader {
        Fader::Strip("voice".into())
    }

    fn fader(of: &Fader, db: f64) -> Command {
        Command::Fader { of: of.clone(), db }
    }

    fn trim(source: &str, db: f64) -> Command {
        Command::Trim {
            strip: "voice".into(),
            source: source.into(),
            db,
        }
    }

    fn late(source: &str, ms: f64) -> Command {
        Command::Late {
            strip: "voice".into(),
            source: source.into(),
            ms,
        }
    }

    /// A change that `back` takes back, whatever it was.
    fn from(back: Command) -> Change {
        Change {
            set: Command::MeasureAgain,
            back,
        }
    }

    /// All that is taken back, the newest first.
    fn taken(undo: &mut Undo) -> Vec<Command> {
        let changes = std::iter::from_fn(|| undo.take());
        changes.map(|change| change.back).collect()
    }

    #[test]
    fn what_somebody_else_changed_since_is_not_left() {
        let (desk, mut state) = (desk(), state());
        let set = |state: &mut State, db, muted, source: &str| {
            let strip = state.strips.get_mut("voice").unwrap();
            (strip.fader_db, strip.muted) = (db, muted);
            strip.source = source.into();
        };
        let mute = Command::Mute {
            of: strip(),
            muted: true,
        };
        let choose = Command::Choose {
            strip: "voice".into(),
            source: "cable".into(),
        };
        let ours = [fader(&strip(), -3.1), mute, choose, trim("cable", 40.0)];
        let left = |state: &State| ours.each_ref().map(|set| is_left(&desk, state, set));
        set(&mut state, -3.1, true, "cable");
        assert_eq!(left(&state), [true; 4]);
        // Live gives it with fewer digits.
        set(&mut state, -3.08, true, "cable");
        assert_eq!(left(&state), [true; 4]);
        set(&mut state, -3.2, false, "radio");
        assert_eq!(left(&state), [false, false, false, true]);
        // As much as is shown as another number.
        set(&mut state, SAME_DB, false, "cable");
        assert!(!is_left(&desk, &state, &fader(&strip(), 0.0)));
        // The strip is gone: the mixer says so.
        assert!(is_left(&desk, &State::default(), &ours[0]));
    }

    #[test]
    fn a_move_is_left_where_it_ended() {
        let mut undo = Undo::default();
        for (from, to) in [(0.0, -1.0), (-1.0, -2.0)] {
            let change = Change {
                set: fader(&strip(), to),
                back: fader(&strip(), from),
            };
            undo.did(change, 0.0);
        }
        let whole = Change {
            set: fader(&strip(), -2.0),
            back: fader(&strip(), 0.0),
        };
        assert_eq!(undo.take(), Some(whole));
    }

    #[test]
    fn a_change_is_taken_back_to_what_was() {
        let (mut desk, mut state, status) = (desk(), state(), status());
        let settings: CompressorSettings = serde_json::from_str(
            r#"{"threshold_db":-9.0,"ratio":4.0,"attack_ms":1.0,"release_ms":2.0}"#,
        )
        .unwrap();
        let ours = InsertView::Compressor {
            site: Some(settings),
        };
        desk.submasters[0].inserts.push(ours);
        let group = Fader::Submaster("speech".into());
        let set = SubmasterState {
            fader_db: -2.0,
            muted: true,
            point_lufs: Some(-19.0),
            by_hand: false,
        };
        state.submasters.insert("speech".into(), set);

        let mute = |of: Fader, muted| Command::Mute { of, muted };
        let level = state.strips["voice"].fader_db;
        let point = |of: Fader, lufs| Command::Point { of, lufs };
        let choose = |source: &str| Command::Choose {
            strip: "voice".into(),
            source: source.into(),
        };
        let hold = |on| Command::Hold {
            submaster: "speech".into(),
            on,
        };
        let insert = |nth| InsertId {
            at: Place::Submaster("speech".into()),
            nth,
        };
        let plugins = |on| Command::Plugins {
            insert: insert(0),
            on,
        };
        let device = |settings, on| Command::Device {
            insert: insert(1),
            settings: DeviceSettings::Compressor(settings),
            on,
        };
        let other = CompressorSettings {
            threshold_db: -20.0,
            ..settings
        };
        for (change, wanted) in [
            (mute(strip(), true), mute(strip(), false)),
            (mute(group.clone(), false), mute(group.clone(), true)),
            (fader(&strip(), 3.0), fader(&strip(), level)),
            (fader(&group, 3.0), fader(&group, -2.0)),
            (point(strip(), Some(-20.0)), point(strip(), None)),
            (point(group.clone(), None), point(group, Some(-19.0))),
            (hold(false), hold(true)),
            (choose("cable"), choose("radio")),
            (trim("radio", 9.0), trim("radio", -3.0)),
            (trim("cable", 9.0), trim("cable", 1.0)),
            (late("radio", 9.0), late("radio", 170.0)),
            (plugins(false), plugins(true)),
            (device(other, false), device(settings, true)),
        ] {
            assert_eq!(back(&desk, &state, Some(&status), &change), Some(wanted));
        }
        for change in [
            Command::MeasureAgain,
            fader(&Fader::Strip("gone".into()), 0.0),
            Command::Listen { to: Listen::Stream },
            Command::End,
            trim("gone", 0.0),
        ] {
            assert_eq!(back(&desk, &state, Some(&status), &change), None);
        }
        assert_eq!(back(&desk, &state, None, &plugins(false)), None);
    }

    #[test]
    fn a_slider_on_its_way_is_one_change() {
        let mut undo = Undo::default();
        assert!(undo.is_empty());
        undo.did(from(trim("radio", 1.0)), 0.0);
        undo.did(from(trim("radio", 2.0)), 1_400.0);
        undo.did(from(trim("radio", 3.0)), 2_800.0);
        // After a rest, and of another source, it is another one.
        undo.did(from(trim("radio", 4.0)), 4_300.0);
        undo.did(from(trim("cable", 5.0)), 4_400.0);
        undo.did(from(late("cable", 5.0)), 4_400.0);
        undo.did(from(late("cable", 6.0)), 4_400.0);
        undo.did(from(late("radio", 6.0)), 4_400.0);
        assert!(!undo.is_empty());
        let taken: Vec<_> = taken(&mut undo);
        let wanted = [
            late("radio", 6.0),
            late("cable", 5.0),
            trim("cable", 5.0),
            trim("radio", 4.0),
            trim("radio", 1.0),
        ];
        assert_eq!(taken, wanted);
    }

    #[test]
    fn two_faders_under_two_fingers_are_two_changes() {
        let group = Fader::Submaster("speech".into());
        let mut undo = Undo::default();
        for step in 0..20 {
            let (db, at) = (-f64::from(step), f64::from(step) * 100.0);
            undo.did(from(fader(&strip(), db)), at);
            // The other finger rests after its first steps.
            if step < 3 {
                undo.did(from(fader(&group, db)), at);
            }
        }
        // After a rest it is a move of its own, and one with a switch between is not one.
        undo.did(from(fader(&group, -3.0)), 1_800.0);
        let mute = Command::Mute {
            of: group.clone(),
            muted: false,
        };
        undo.did(from(mute.clone()), 1_900.0);
        undo.did(from(fader(&group, -4.0)), 1_900.0);
        let wanted = [
            fader(&group, -4.0),
            mute,
            fader(&group, -3.0),
            fader(&group, 0.0),
            fader(&strip(), 0.0),
        ];
        assert_eq!(taken(&mut undo), wanted);
    }

    #[test]
    fn a_switch_is_always_its_own_change() {
        let mute = |muted| Command::Mute { of: strip(), muted };
        let device = |on, threshold_db| {
            let settings = format!(
                r#"{{"threshold_db":{threshold_db:.1},"ratio":4.0,"attack_ms":1.0,"release_ms":2.0}}"#
            );
            Command::Device {
                insert: InsertId {
                    at: Place::Strip("voice".into()),
                    nth: 0,
                },
                settings: DeviceSettings::Compressor(serde_json::from_str(&settings).unwrap()),
                on,
            }
        };
        let mut undo = Undo::default();
        for change in [
            mute(true),
            mute(false),
            device(true, -9.0),
            device(true, -8.0),
            device(false, -8.0),
        ] {
            undo.did(from(change), 0.0);
        }
        let taken: Vec<_> = taken(&mut undo);
        let wanted = [
            device(false, -8.0),
            device(true, -9.0),
            mute(false),
            mute(true),
        ];
        assert_eq!(taken, wanted);
    }

    #[test]
    fn points_and_faders_move_as_one_too() {
        let group = Fader::Submaster("speech".into());
        let point = |of: &Fader, lufs| Command::Point {
            of: of.clone(),
            lufs: Some(lufs),
        };
        let mut undo = Undo::default();
        for change in [
            point(&strip(), -1.0),
            point(&strip(), -2.0),
            point(&group, -3.0),
            fader(&strip(), -4.0),
            fader(&strip(), -5.0),
            fader(&group, -6.0),
        ] {
            undo.did(from(change), 0.0);
        }
        let taken: Vec<_> = taken(&mut undo);
        let left = [
            fader(&group, -6.0),
            fader(&strip(), -4.0),
            point(&group, -3.0),
            point(&strip(), -1.0),
        ];
        assert_eq!(taken, left);
    }

    #[test]
    fn nothing_from_before_another_tuning_is_taken_back() {
        let mut undo = Undo::default();
        undo.did(from(trim("cable", 1.0)), 0.0);
        // The first word of the engine is about what is there.
        undo.follow("one", 2);
        undo.follow("one", 2);
        assert!(!undo.is_empty());
        undo.follow("one", 3);
        assert!(undo.is_empty());
        undo.did(from(trim("cable", 1.0)), 0.0);
        // Nobody knows what happened before this start.
        undo.follow("two", 3);
        assert!(undo.is_empty());
    }

    #[test]
    fn what_could_not_be_taken_back_stays() {
        let mut undo = Undo::default();
        undo.did(from(trim("radio", 1.0)), 0.0);
        let back = undo.take().unwrap();
        undo.keep(back);
        // It is a change of its own, whatever comes next.
        undo.did(from(trim("radio", 2.0)), 0.0);
        assert_eq!(taken(&mut undo), [trim("radio", 2.0), trim("radio", 1.0)]);
    }

    #[test]
    fn what_was_asked_for_cannot_be_asked_for_again() {
        let mut undo = Undo::default();
        undo.did(from(trim("radio", 1.0)), 0.0);
        undo.did(from(trim("cable", 1.0)), 0.0);
        undo.ask();
        assert!(!undo.is_empty());
        undo.ask();
        assert!(undo.is_empty());
        assert_eq!(undo.take(), Some(from(trim("cable", 1.0))));
        assert!(undo.is_empty());
        // Changed meanwhile: that is there to be asked for.
        undo.did(from(late("cable", 1.0)), 0.0);
        assert!(!undo.is_empty());
        assert_eq!(undo.take(), Some(from(late("cable", 1.0))));
        assert!(!undo.is_empty());
        undo.ask();
        assert_eq!(undo.take(), Some(from(trim("radio", 1.0))));
        assert!(undo.is_empty());
    }

    #[test]
    fn the_oldest_is_forgotten() {
        let mut undo = Undo::default();
        for nth in 0..101 {
            undo.did(
                from(trim("radio", f64::from(nth))),
                f64::from(nth) * 2_000.0,
            );
        }
        let taken: Vec<_> = taken(&mut undo);
        assert_eq!(taken.len(), 100);
        assert_eq!(taken.last(), Some(&trim("radio", 1.0)));
    }
}
