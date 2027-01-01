//! What the stream lost, for the log, where each loss has its second, and for
//! whoever judges the network's devices from outside.

use std::time::{Duration, Instant};

use sx_dante::Lost;
use sx_proto::{ChainStatus, DanteStatus, Desk, DeviceState, FADER_MIN_DB, Place, State, Status};

use crate::health::{Silent, open};

/// So long after a device has started nothing that is lost is a fault.
const BEGINS: Duration = Duration::from_secs(10);
/// A loss of one kind is written down so often at the most.
const EVERY: Duration = Duration::from_secs(10);

/// A count that is written down when it rises.
#[derive(Clone, Copy, Debug, Default)]
struct Told {
    count: u64,
    at: Option<Instant>,
}

impl Told {
    /// How much more it is than was written down, if that is to be done now.
    fn more(&mut self, now: Instant, count: u64) -> Option<u64> {
        let may = |at| now.saturating_duration_since(at) >= EVERY;
        let more = count.saturating_sub(self.count);
        if more == 0 || !self.at.is_none_or(may) {
            return None;
        }
        *self = Self {
            count,
            at: Some(now),
        };
        Some(more)
    }
}

/// How much more a count is than when it was looked at last.
fn rise(before: &mut u64, now: u64) -> u64 {
    now.saturating_sub(std::mem::replace(before, now))
}

/// A line for the log.
#[derive(Clone, Debug, PartialEq)]
pub enum Loss {
    /// Blocks of the stream were not made, or too late to be sent.
    Blocks(u64),
    /// Blocks that an insert gave back broken, and that were silenced.
    Broken(u64),
    /// The device's time jumped over so many frames.
    Skipped(u64),
    /// So many frames did not come from the network, for each input that lacks
    /// some.
    Inputs(Vec<(String, u64)>),
}

/// Counts from each start of the device: the numbers on the network begin with
/// it too.
#[derive(Default)]
pub struct Losses {
    /// Which start of the device it is, and since when it is known.
    begun: Option<(u64, Instant)>,
    lost: Lost,
    blocks: u64,
    broken: u64,
    /// Per chain.
    dry: Vec<u64>,
    told: [Told; 3],
    inputs: Inputs,
}

/// What each input of the device lost, as far as written down.
#[derive(Default)]
struct Inputs {
    lost: Vec<u64>,
    at: Option<Instant>,
}

impl Inputs {
    /// One line has them all: what the network loses, many of them lose.
    fn more(&mut self, now: Instant, dante: &DanteStatus) -> Option<Loss> {
        let may = |at| now.saturating_duration_since(at) >= EVERY;
        if !self.at.is_none_or(may) {
            return None;
        }
        self.lost.resize(dante.receive.len(), 0);
        let inputs = self.lost.iter_mut().zip(&dante.receive);
        // One whose sender is gone goes on losing: it is told once it is back.
        let there = inputs.filter(|(_, input)| input.receiving);
        let more = there.map(|(told, input)| (input.label.clone(), rise(told, input.lost)));
        let more: Vec<_> = more.filter(|(_, frames)| *frames > 0).collect();
        if more.is_empty() {
            return None;
        }
        self.at = Some(now);
        Some(Loss::Inputs(more))
    }
}

impl Losses {
    /// Takes the next status: what is to be written down of it. Nothing is
    /// counted while no device runs.
    pub fn count(
        &mut self,
        now: Instant,
        desk: &Desk,
        state: &State,
        status: &Status,
    ) -> Vec<Loss> {
        let runs = |dante: &&DanteStatus| dante.state == DeviceState::Running;
        let Some(dante) = status.dante.as_ref().filter(runs) else {
            return Vec::new();
        };
        let since = match self.begun {
            Some((starts, since)) if starts == dante.starts => since,
            _ => {
                self.begins(dante.starts, now);
                now
            }
        };
        let begins = now.saturating_duration_since(since) < BEGINS;
        let missed =
            rise(&mut self.blocks, dante.lost_blocks) + rise(&mut self.broken, status.broken);
        self.dry.resize(status.chains.len(), 0);
        let mut late = 0;
        for (chain, before) in status.chains.iter().zip(&mut self.dry) {
            let more = rise(before, chain.dry);
            late += if is_heard(desk, state, &status.silenced, chain) {
                more
            } else {
                0
            };
        }
        if begins {
            self.lost.begins += missed + late;
        } else {
            self.lost.missed += missed;
            self.lost.late += late;
        }
        self.written(now, dante, status)
    }

    /// What the device counts begins anew with it. The engine and the chains go
    /// on.
    fn begins(&mut self, starts: u64, now: Instant) {
        self.begun = Some((starts, now));
        self.lost = Lost::default();
        self.blocks = 0;
        self.told[0] = Told::default();
        self.inputs = Inputs::default();
    }

    /// Everything since the start of the device.
    pub const fn lost(&self) -> Lost {
        self.lost
    }

    fn written(&mut self, now: Instant, dante: &DanteStatus, status: &Status) -> Vec<Loss> {
        let [blocks, broken, skipped] = &mut self.told;
        let blocks = blocks.more(now, dante.lost_blocks).map(Loss::Blocks);
        let broken = broken.more(now, status.broken).map(Loss::Broken);
        let skipped = skipped.more(now, status.lost_frames).map(Loss::Skipped);
        let inputs = self.inputs.more(now, dante);
        let all = [blocks, broken, skipped, inputs];
        all.into_iter().flatten().collect()
    }
}

/// Whether the stream has the sound that goes through the chain.
fn is_heard(desk: &Desk, state: &State, silenced: &Silent, chain: &ChainStatus) -> bool {
    let is_up = |fader_db| fader_db > FADER_MIN_DB;
    open(desk, state, silenced).any(|(strip, source)| {
        let strip = &desk.strips[strip];
        if !is_up(state.strips[&strip.id].fader_db)
            || !is_up(state.submasters[&strip.submaster].fader_db)
        {
            return false;
        }
        match &chain.insert.at {
            Place::Source {
                strip: of,
                source: from,
            } => *of == strip.id && *from == strip.sources[source].id,
            Place::Strip(of) => *of == strip.id,
            Place::Submaster(of) => *of == strip.submaster,
        }
    })
}

#[cfg(test)]
mod tests {
    use sx_proto::{
        ChainState, InsertId, Receiving, Silenced, SourceState, SourceView, StripState, StripView,
        SubmasterState, SubmasterView,
    };

    use super::*;

    /// A strip with two sources, of which the cable is chosen, one that is muted,
    /// and one whose fader is closed; all in one submaster.
    fn site() -> (Desk, State) {
        let source = |id: &str| SourceView {
            id: id.into(),
            ..SourceView::default()
        };
        let strip = |id: &str| StripView {
            id: id.into(),
            submaster: "all".into(),
            sources: vec![source("cable"), source("radio")],
            ..StripView::default()
        };
        let desk = Desk {
            submasters: vec![SubmasterView {
                id: "all".into(),
                ..SubmasterView::default()
            }],
            strips: ["voice", "muted", "closed"].map(strip).into(),
            ..Desk::default()
        };
        let set = |muted, fader_db| StripState {
            auto: false,
            fader_db,
            pan: 0.0,
            muted,
            source: "cable".into(),
            sources: std::collections::BTreeMap::<String, SourceState>::new(),
            point_lufs: None,
        };
        let mut state = State::default();
        state.strips.insert("voice".into(), set(false, 0.0));
        state.strips.insert("muted".into(), set(true, 0.0));
        state
            .strips
            .insert("closed".into(), set(false, FADER_MIN_DB));
        let all = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        state.submasters.insert("all".into(), all);
        (desk, state)
    }

    fn chain(at: Place, dry: u64) -> ChainStatus {
        ChainStatus {
            insert: InsertId { at, nth: 0 },
            state: ChainState::Running,
            latency_ms: 0.0,
            problem: None,
            restarts: 0,
            // Those of the plug-ins to compare with, which nobody hears, too.
            missed: 7 * dry,
            dry,
            window: None,
            plugins: Vec::new(),
        }
    }

    fn status(change: impl FnOnce(&mut Status, &mut DanteStatus)) -> Status {
        let mut status = Status::default();
        let input = |label: &str| Receiving {
            label: label.into(),
            receiving: true,
            ..Receiving::default()
        };
        let mut dante = DanteStatus {
            receive: vec![input("L"), input("R")],
            ..DanteStatus::default()
        };
        (dante.state, dante.starts) = (DeviceState::Running, 1);
        change(&mut status, &mut dante);
        status.dante = Some(dante);
        status
    }

    const fn lost(begins: u64, missed: u64, late: u64) -> Lost {
        Lost {
            begins,
            missed,
            late,
        }
    }

    #[test]
    fn what_a_plug_in_misses_counts_where_somebody_hears_it() {
        let (desk, state) = site();
        let source = |of: &str| Place::Source {
            strip: "voice".into(),
            source: of.into(),
        };
        let start = Instant::now();
        let later = start + BEGINS;
        for (at, heard) in [
            (source("cable"), 1),
            (source("radio"), 0),
            (Place::Strip("voice".into()), 1),
            (Place::Strip("muted".into()), 0),
            (Place::Submaster("all".into()), 1),
            (Place::Strip("closed".into()), 0),
            (Place::Submaster("other".into()), 0),
        ] {
            let mut losses = Losses::default();
            let mut count = |now, missed| {
                let status = status(|status, _| status.chains = vec![chain(at.clone(), missed)]);
                assert_eq!(losses.count(now, &desk, &state, &status), []);
                losses.lost()
            };
            assert_eq!(count(start, 2), lost(2 * heard, 0, 0));
            assert_eq!(count(later, 5), lost(2 * heard, 0, 3 * heard));
            assert_eq!(count(later, 5), lost(2 * heard, 0, 3 * heard), "{at}");
        }
        // Nobody hears what is kept silent.
        let silent = status(|status, _| {
            status.chains = vec![chain(Place::Strip("voice".into()), 2)];
            status.silenced = [("voice".into(), Silenced::Runs)].into();
        });
        let mut losses = Losses::default();
        losses.count(start, &desk, &state, &silent);
        assert_eq!(losses.lost(), Lost::default());
    }

    #[test]
    fn blocks_that_are_not_sent_and_broken_ones_are_missed() {
        let (desk, state) = site();
        let mut losses = Losses::default();
        let start = Instant::now();
        let mut count = |second, blocks, broken| {
            let status = status(|status, dante| {
                dante.lost_blocks = blocks;
                status.broken = broken;
            });
            let now = start + Duration::from_secs(second);
            (losses.count(now, &desk, &state, &status), losses.lost())
        };
        assert_eq!(count(0, 0, 0), (vec![], lost(0, 0, 0)));
        assert_eq!(count(9, 4, 0), (vec![Loss::Blocks(4)], lost(4, 0, 0)));
        assert_eq!(count(10, 4, 3), (vec![Loss::Broken(3)], lost(4, 3, 0)));
        // Each is counted, and written down again after a while.
        assert_eq!(count(18, 6, 3), (vec![], lost(4, 5, 0)));
        assert_eq!(count(19, 7, 3), (vec![Loss::Blocks(3)], lost(4, 6, 0)));
    }

    #[test]
    fn a_device_that_starts_again_counts_from_the_beginning() {
        let (desk, state) = site();
        let mut losses = Losses::default();
        let start = Instant::now();
        let mut count = |second, device, starts, blocks, broken| {
            let status = status(|status, dante| {
                (dante.state, dante.starts) = (device, starts);
                dante.lost_blocks = blocks;
                dante.receive[0].lost = 10 * blocks;
                status.broken = broken;
            });
            let now = start + Duration::from_secs(second);
            (losses.count(now, &desk, &state, &status), losses.lost())
        };
        let input = |frames| Loss::Inputs(vec![("L".into(), frames)]);
        // The network comes a minute after the program.
        assert_eq!(
            count(0, DeviceState::Waiting, 0, 0, 0),
            (vec![], Lost::default())
        );
        let first = (vec![Loss::Blocks(5), input(50)], lost(5, 0, 0));
        assert_eq!(count(60, DeviceState::Running, 1, 5, 0), first);
        let second = (vec![Loss::Blocks(3), input(30)], lost(5, 3, 0));
        assert_eq!(count(71, DeviceState::Running, 1, 8, 0), second);
        // It is gone, and nothing of the one before is said of the next.
        assert_eq!(
            count(80, DeviceState::Retrying, 1, 0, 1),
            (vec![], lost(5, 3, 0))
        );
        let third = (
            vec![Loss::Blocks(4), Loss::Broken(1), input(40)],
            lost(5, 0, 0),
        );
        assert_eq!(count(82, DeviceState::Running, 2, 4, 1), third);
    }

    #[test]
    fn sound_that_does_not_come_is_written_down_with_its_input() {
        let (desk, state) = site();
        let mut losses = Losses::default();
        let now = Instant::now();
        let mut written = |change: fn(&mut Status, &mut DanteStatus)| {
            losses.count(now, &desk, &state, &status(change))
        };
        assert_eq!(written(|_, _| {}), []);
        // The sender is gone: nobody has to be told each time.
        let gone = written(|_, dante| {
            dante.receive[0].lost = 48;
            dante.receive[0].receiving = false;
        });
        assert_eq!(gone, []);
        let back = written(|status, dante| {
            status.lost_frames = 128;
            dante.receive[0].lost = 96;
            dante.receive[1].lost = 16;
        });
        let both = vec![("L".into(), 96), ("R".into(), 16)];
        assert_eq!(
            back,
            [Loss::Skipped(128), Loss::Inputs(both)],
            "the frames of both, and those left out"
        );
        assert_eq!(losses.lost(), Lost::default(), "that is the network's");
        let off = Status::default();
        assert_eq!(losses.count(now, &desk, &state, &off), []);
    }
}
