//! Where everything is on the map of the sound: from the left to the right is
//! the time from the stage to the stream, and all sounds of a group come
//! together in what the group does. Across everything is in percent of the
//! whole way, down in percent of the group, so that no screen has to be
//! measured.

use sx_proto::{ChainState, Desk, InsertId, InsertView, Place, State, Status};

use super::{Doing, brief, chain, device, late_ms_of, takes_ms, way};

/// So wide is a device at least, for its name to have room.
const BLOCK: f64 = 7.5;
/// The same for what a group does together.
const WIDE: f64 = 10.5;
/// So much room the ways have at least to come together.
const BEND: f64 = 6.0;
/// Where a group without devices is together.
const TOGETHER: f64 = 96.0;
/// How high a muted row is, compared with one that is heard: its name unmutes
/// it, so a finger has to find it.
pub const LOW: f64 = 0.65;

/// A device on a way.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub id: InsertId,
    pub name: String,
    /// What it takes, in milliseconds.
    pub ms: f64,
    pub doing: Doing,
    pub left: f64,
    pub wide: f64,
}

/// The way of a strip's sound to its group.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The places of the strip and of its source that is heard.
    pub strip: usize,
    pub source: usize,
    pub muted: bool,
    pub top: f64,
    pub high: f64,
    /// Where the sound comes in.
    pub enter: f64,
    /// It comes later than the first ones by this, in milliseconds.
    pub late: f64,
    /// How long it waits before its devices, in milliseconds; less than nothing
    /// is too late. Nothing while the engine does not tell it.
    pub waits: Option<f64>,
    pub blocks: Vec<Block>,
    /// Where it leaves its row for the others.
    pub bend: f64,
}

impl Row {
    #[must_use]
    pub fn middle(&self) -> f64 {
        self.top + self.high / 2.0
    }

    /// Where its first device begins, or where it bends when it has none.
    #[must_use]
    pub fn first(&self) -> f64 {
        self.blocks.first().map_or(self.bend, |block| block.left)
    }
}

/// A submaster and what goes into it.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub nth: usize,
    /// The whole of it is muted, whatever its strips are.
    pub muted: bool,
    /// How high it is: a row that is heard counts 1.
    pub weight: f64,
    pub rows: Vec<Row>,
    /// Where its sounds are together, across and down.
    pub join: f64,
    pub middle: f64,
    pub blocks: Vec<Block>,
}

/// The whole of it, in the order of the submasters.
#[must_use]
pub fn map(desk: &Desk, state: &State, status: Option<&Status>) -> Vec<Group> {
    let groups = desk.submasters.iter().enumerate();
    let groups = groups.map(|(nth, submaster)| {
        let at = Place::Submaster(submaster.id.clone());
        let mut blocks = blocks(desk, state, status, &at);
        let ms: f64 = blocks.iter().map(|block| block.ms).sum();
        let least = WIDE * blocks.len() as f64;
        let join = if blocks.is_empty() {
            TOGETHER
        } else {
            (100.0 - across(desk, ms)).min(100.0 - least)
        };
        let more = 100.0 - join - least;
        let mut left = join;
        for block in &mut blocks {
            // More room than they need is for those that take time.
            let part = if ms > 0.0 { block.ms / ms } else { 0.0 };
            (block.left, block.wide) = (left, WIDE + more * part);
            left += block.wide;
        }
        let mut rows = rows(desk, state, status, &submaster.id, ms, join);
        let weight = rows.iter().map(|row| row.high).sum();
        let mut top = 0.0;
        for row in &mut rows {
            row.high *= 100.0 / weight;
            row.top = top;
            top += row.high;
        }
        // In the middle of what is heard there.
        let mut heard: Vec<_> = rows.iter().filter(|row| !row.muted).collect();
        if heard.is_empty() {
            heard = rows.iter().collect();
        }
        let middle = match (heard.first(), heard.last()) {
            (Some(first), Some(last)) => f64::midpoint(first.middle(), last.middle()),
            _ => 50.0,
        };
        let set = state.submasters.get(&submaster.id);
        Group {
            nth,
            muted: set.is_some_and(|set| set.muted),
            weight,
            rows,
            join,
            middle,
            blocks,
        }
    });
    groups.collect()
}

/// A time in percent of the whole way.
fn across(desk: &Desk, ms: f64) -> f64 {
    if desk.total_ms > 0.0 {
        (ms / desk.total_ms * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// The strips of the submaster `id`, whose devices take `ms`. The rows are not
/// in their places yet.
fn rows(
    desk: &Desk,
    state: &State,
    status: Option<&Status>,
    id: &str,
    ms: f64,
    join: f64,
) -> Vec<Row> {
    let strips = desk.strips.iter().enumerate();
    let strips = strips.filter(|(_, strip)| strip.submaster == id);
    let rows = strips.map(|(place, strip)| {
        let nth = state.chosen(strip);
        let muted = state.strips.get(&strip.id).is_some_and(|set| set.muted);
        let late = late_ms_of(state, strip, nth);
        let way = status.and_then(|status| way(desk, state, status, place, nth));
        let held = status.and_then(|status| status.held_ms.get(place).copied());
        let held = held.unwrap_or(0.0).max(0.0);

        let bend = (100.0 - across(desk, ms + held)).min(join - BEND);
        let mut all = strip.sources.get(nth).map_or_else(Vec::new, |source| {
            let at = Place::Source {
                strip: strip.id.clone(),
                source: source.id.clone(),
            };
            blocks(desk, state, status, &at)
        });
        let own = Place::Strip(strip.id.clone());
        all.extend(blocks(desk, state, status, &own));
        let mut left = bend;
        for block in all.iter_mut().rev() {
            block.wide = across(desk, block.ms).max(BLOCK);
            left -= block.wide;
            block.left = left;
        }
        let comes = across(desk, late + way.as_ref().map_or(0.0, |way| way.net));
        Row {
            strip: place,
            source: nth,
            muted,
            top: 0.0,
            high: if muted { LOW } else { 1.0 },
            // Devices without a delay take room that is no time.
            enter: comes.min(left - 2.0).max(0.0),
            late,
            waits: way.map(|way| way.before),
            blocks: all,
            bend,
        }
    });
    rows.collect()
}

/// The devices at `at`, not in their places yet.
fn blocks(desk: &Desk, state: &State, status: Option<&Status>, at: &Place) -> Vec<Block> {
    let inserts = desk.inserts(at).iter().enumerate();
    let blocks = inserts.map(|(nth, insert)| {
        let id = InsertId {
            at: at.clone(),
            nth,
        };
        let chain = status.and_then(|status| chain(status, &id));
        let doing = match insert {
            InsertView::Plugins { .. } => match chain.map(|chain| chain.state) {
                Some(ChainState::Running) => Doing::Works,
                Some(ChainState::Off) => Doing::Out,
                Some(ChainState::Starting) => Doing::Starts,
                Some(ChainState::Failed) => Doing::Fails,
                None => Doing::Rests,
            },
            ours if device(state, &id, ours).is_none_or(|(_, on)| on) => Doing::Works,
            _ => Doing::Out,
        };
        Block {
            ms: takes_ms(status, &id, insert),
            id,
            name: brief(insert),
            doing,
            left: 0.0,
            wide: 0.0,
        }
    });
    blocks.collect()
}

/// How the way at `row` goes over to the middle of its group: 0 where it leaves,
/// 1 where it is there. The page's style has the same for the moving word.
fn over(part: f64) -> f64 {
    part * part * (3.0 - 2.0 * part)
}

/// The line of a way from where it comes in to its group, for a picture of 100
/// by 100.
#[must_use]
pub fn line(row: &Row, group: &Group) -> String {
    const STEPS: u32 = 16;
    let from = row.middle();
    let mut line = format!("{:.2},{from:.2}", row.enter);
    for step in 0..=STEPS {
        let part = f64::from(step) / f64::from(STEPS);
        let x = row.bend + part * (group.join - row.bend);
        let y = from + over(part) * (group.middle - from);
        line += &format!(" {x:.2},{y:.2}");
    }
    line
}

/// The times that are written under the map: where, and what.
#[must_use]
pub fn times(desk: &Desk) -> Vec<(f64, String)> {
    let every = match desk.total_ms {
        total if total > 1_500.0 => 500,
        total if total > 600.0 => 200,
        _ => 100,
    };
    let times = (1..).map(|nth| f64::from(nth * every));
    // The last one has the end's own words beside it.
    let times = times.take_while(|ms| *ms < desk.total_ms * 0.88);
    times
        .map(|ms| (across(desk, ms), format!("{ms:.0}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{desk, out, state, status, wall};
    use super::*;
    use sx_proto::StripView;

    /// The group of the tests' desk: a radio of 170 ms with 70 ms and 50 ms of
    /// plug-ins, held for 20 ms, into 100 ms of plug-ins; of 500 ms.
    fn group() -> Group {
        let mut groups = map(&desk(), &state(), Some(&status()));
        assert_eq!(groups.len(), 1);
        groups.remove(0)
    }

    fn near(found: f64, wanted: f64) {
        assert!((found - wanted).abs() < 1e-9, "{found} is not {wanted}");
    }

    #[test]
    fn plug_ins_of_a_mixer_that_is_off_do_not_fail() {
        let doing = |status: Option<&Status>| {
            let groups = map(&desk(), &state(), status);
            groups[0].blocks[0].doing
        };
        let mut told = status();
        assert_eq!(doing(Some(&told)), Doing::Fails);
        for chain in &mut told.chains {
            chain.state = ChainState::Starting;
        }
        assert_eq!(doing(Some(&told)), Doing::Starts);
        // Switched off, and before the engine has said anything.
        told.chains.clear();
        assert_eq!(doing(Some(&told)), Doing::Rests);
        assert_eq!(doing(None), Doing::Rests);
    }

    #[test]
    fn everything_is_where_its_time_is() {
        let group = group();
        // The last 100 ms of 500 ms, for one chain.
        near(group.join, 80.0);
        let [together] = &group.blocks[..] else {
            panic!("one chain")
        };
        assert_eq!(together.name, "COMP 2 + LIMIT");
        assert_eq!((together.doing, together.ms), (Doing::Fails, 100.0));
        near(together.left, 80.0);
        near(together.wide, 20.0);

        let [row] = &group.rows[..] else {
            panic!("one strip")
        };
        assert_eq!((row.strip, row.source, row.muted), (0, 1, false));
        // It leaves 20 ms before the group's devices, which is too little room
        // to come together.
        near(row.bend, 74.0);
        let names: Vec<_> = row.blocks.iter().map(|b| (&*b.name, b.doing)).collect();
        assert_eq!(names, [("DEESS", Doing::Works), ("EQ 4", Doing::Out)]);
        near(row.blocks[1].left, 64.0);
        near(row.blocks[1].wide, 10.0);
        near(row.blocks[0].left, 50.0);
        near(row.blocks[0].wide, 14.0);
        near(row.first(), 50.0);
        // 170 ms late, and 50 ms on the network.
        near(row.enter, 44.0);
        assert_eq!((row.late, row.waits), (170.0, Some(40.0)));
        assert_eq!((row.top, row.high, row.middle()), (0.0, 100.0, 50.0));
        assert_eq!((group.weight, group.middle), (1.0, 50.0));
    }

    #[test]
    fn a_longer_hold_moves_the_devices_ahead() {
        let mut status = status();
        status.held_ms = vec![120.0];
        let groups = map(&desk(), &state(), Some(&status));
        let row = &groups[0].rows[0];
        near(row.bend, 56.0);
        near(row.first(), 32.0);
        // The source cannot come in behind its devices.
        near(row.enter, 30.0);
    }

    #[test]
    fn before_the_engine_tells_its_times_the_order_is_there() {
        let groups = map(&desk(), &state(), None);
        let group = &groups[0];
        near(group.join, 89.5);
        near(group.blocks[0].wide, 10.5);
        assert_eq!(group.blocks[0].doing, Doing::Rests);
        let row = &group.rows[0];
        assert_eq!(row.waits, None);
        near(row.bend, 83.5);
        near(row.first(), 68.5);
        near(row.enter, 34.0);
        // Nor does a desk without a time break it.
        let nothing = Desk {
            total_ms: 0.0,
            ..desk()
        };
        near(map(&nothing, &state(), None)[0].rows[0].enter, 0.0);
    }

    #[test]
    fn devices_without_a_delay_get_what_they_need_and_the_others_the_rest() {
        let mut desk = desk();
        let ours = InsertView::Compressor { site: None };
        desk.submasters[0].inserts.push(ours.clone());
        desk.strips[0].sources[1].inserts = vec![ours];
        let mut status = status();
        // It was the radio's plug-ins'.
        status.chains.remove(0);
        let groups = map(&desk, &state(), Some(&status));
        let group = &groups[0];
        near(group.join, 79.0);
        near(group.blocks[0].wide, 10.5);
        near(group.blocks[1].left, 89.5);
        near(group.blocks[1].wide, 10.5);
        assert_eq!(group.blocks[1].name, "COMP");
        assert_eq!(group.blocks[1].doing, Doing::Works);
        near(group.rows[0].blocks[0].wide, 7.5);
        // More time than the names need.
        status.chains[1].latency_ms = 150.0;
        let groups = map(&desk, &state(), Some(&status));
        near(groups[0].join, 70.0);
        near(groups[0].blocks[0].wide, 19.5);
        near(groups[0].blocks[1].wide, 10.5);
    }

    #[test]
    fn muted_rows_are_low_and_the_group_is_in_the_middle_of_the_others() {
        let mut desk = desk();
        for id in ["second", "third"] {
            desk.strips.push(StripView {
                id: id.into(),
                ..desk.strips[0].clone()
            });
        }
        desk.strips.push(StripView {
            id: "elsewhere".into(),
            submaster: "band".into(),
            ..StripView::default()
        });
        desk.submasters.push(sx_proto::SubmasterView {
            id: "band".into(),
            ..sx_proto::SubmasterView::default()
        });
        desk.submasters.push(sx_proto::SubmasterView::default());
        let mut state = state();
        let mut muted = state.strips["voice"].clone();
        muted.muted = true;
        state.strips.insert("third".into(), muted.clone());
        let groups = map(&desk, &state, None);
        let of = |group: &Group| group.rows.iter().map(|row| row.strip).collect::<Vec<_>>();
        assert_eq!((of(&groups[0]), of(&groups[1])), (vec![0, 1, 2], vec![3]));
        let group = &groups[0];
        near(group.weight, 2.65);
        near(group.rows[0].high, 100.0 / 2.65);
        near(group.rows[2].top, 200.0 / 2.65);
        near(group.rows[2].high, 65.0 / 2.65);
        near(group.middle, 100.0 / 2.65);
        near(groups[1].join, 96.0);
        near(groups[2].middle, 50.0);
        // When nothing is heard, in the middle of all.
        for id in ["voice", "second"] {
            state.strips.insert(id.into(), muted.clone());
        }
        near(map(&desk, &state, None)[0].middle, 50.0);
        // The whole group is another matter.
        let mute = |id: &str, muted| {
            let set = sx_proto::SubmasterState {
                fader_db: 0.0,
                muted,
                point_lufs: None,
                by_hand: false,
            };
            (id.to_owned(), set)
        };
        state.submasters = [mute("speech", true), mute("band", false)].into();
        let muted = map(&desk, &state, None);
        assert_eq!(
            muted.iter().map(|g| g.muted).collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn a_device_of_ours_takes_its_look_ahead() {
        let mut desk = desk();
        desk.strips[0].inserts.push(wall());
        let groups = map(&desk, &state(), Some(&status()));
        let last = groups[0].rows[0].blocks.last().unwrap();
        assert_eq!((&*last.name, last.ms), ("WALL", 10.0));
        assert_eq!(last.doing, Doing::Works);
        let mut state = state();
        state.devices = vec![out(&wall())];
        let groups = map(&desk, &state, Some(&status()));
        assert_eq!(groups[0].rows[0].blocks[2].doing, Doing::Out);
    }

    #[test]
    fn a_line_goes_from_its_row_to_the_group() {
        let mut group = group();
        group.middle = 80.0;
        let row = &group.rows[0];
        let line = line(row, &group);
        let points: Vec<_> = line.split(' ').collect();
        assert_eq!(points.len(), 18);
        assert_eq!(
            (points[0], points[1], points[9], points[17]),
            ("44.00,50.00", "74.00,50.00", "77.00,65.00", "80.00,80.00")
        );
        assert_eq!(points[5], "75.50,54.69");
    }

    #[test]
    fn round_times_are_written_under_it() {
        let of = |total_ms| {
            let desk = Desk {
                total_ms,
                ..Desk::default()
            };
            let times = times(&desk).into_iter();
            times
                .map(|(at, ms)| format!("{ms} {at:.1}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(of(500.0), ["100 20.0", "200 40.0", "300 60.0", "400 80.0"]);
        assert_eq!(of(888.7), ["200 22.5", "400 45.0", "600 67.5"]);
        assert_eq!(of(2_000.0), ["500 25.0", "1000 50.0", "1500 75.0"]);
        assert_eq!(of(600.0).len(), 5);
        assert_eq!(of(1_500.0).len(), 6);
        // The end's words begin where the 22nd would be.
        assert_eq!(of(12_500.0).len(), 21);
        assert!(of(0.0).is_empty());
    }
}
