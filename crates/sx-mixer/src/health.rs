//! What is wrong, in words, for whoever looks: the worst first.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sx_proto::{
    AUTO_DB, ChainState, ChainStatus, DanteStatus, Desk, DeviceState, Health, Silenced, State,
    Status,
};

/// What was lost is told for this long.
const LATELY: Duration = Duration::from_secs(60);

/// A count that should stand still.
#[derive(Default)]
struct Count {
    last: u64,
    rose: Option<Instant>,
}

impl Count {
    /// Whether it rose lately. What it stands at first counts too: there was
    /// nothing before the start.
    fn rose(&mut self, now: Instant, count: u64) -> bool {
        if count > self.last {
            self.rose = Some(now);
        }
        // It starts from the beginning with everything else.
        self.last = count;
        self.rose
            .is_some_and(|at| now.saturating_duration_since(at) < LATELY)
    }
}

/// When the sources of every strip came with more than fits.
#[derive(Default)]
pub struct Cut(Vec<Vec<Option<Instant>>>);

impl Cut {
    /// `cut` says for which of them that is so now.
    pub fn look(&mut self, now: Instant, cut: &[Vec<bool>]) {
        self.0.resize_with(cut.len(), Vec::new);
        for (last, cut) in self.0.iter_mut().zip(cut) {
            last.resize(cut.len(), None);
            for (last, _) in last.iter_mut().zip(cut).filter(|(_, cut)| **cut) {
                *last = Some(now);
            }
        }
    }

    /// For which of them it was so in the last minute.
    pub fn lately(&self, now: Instant) -> Vec<Vec<bool>> {
        let lately =
            |at: &Option<Instant>| at.is_some_and(|at| now.saturating_duration_since(at) < LATELY);
        let strips = self.0.iter();
        strips
            .map(|strip| strip.iter().map(lately).collect())
            .collect()
    }
}

/// Judges one status after the other.
#[derive(Default)]
pub struct Judge {
    lost: Count,
    blocks: Count,
    broken: Count,
    missed: Count,
}

impl Judge {
    /// Fills in the health and the problems of `status`. `added_db` is what AUTO
    /// adds to each strip.
    pub fn judge(
        &mut self,
        now: Instant,
        desk: &Desk,
        state: &State,
        added_db: &[f64],
        status: &mut Status,
    ) {
        let mut found: Vec<(Health, String)> = Vec::new();
        let mut say = |health, text: String| found.push((health, text));
        let silenced = &status.silenced;
        if let Some(dante) = &status.dante {
            device(dante, &mut say);
            unknown(desk, state, silenced, &mut say);
            sources(desk, state, silenced, dante, &mut say);
            if self.blocks.rose(now, dante.lost_blocks) {
                say(
                    Health::Bad,
                    "blocks of the stream were not ready in time in the last minute, and sound was lost"
                        .into(),
                );
            }
            // A block that takes long is no fault as long as there is time in
            // hand: beside other programs the thread is held up all the time.
            if dante.behind_us * 2 > dante.in_hand_us && dante.in_hand_us > 0 {
                say(
                    Health::Warn,
                    format!(
                        "the sound thread was {} ms behind within a minute; from {} ms on sound is lost",
                        dante.behind_us / 1_000,
                        dante.in_hand_us / 1_000
                    ),
                );
            }
        }
        for chain in &status.chains {
            plugins(chain, &mut say);
        }
        waits(desk, state, silenced, &status.waits_ms, &mut say);
        inputs(desk, state, silenced, &status.cut, added_db, &mut say);
        if self.lost.rose(now, status.lost_frames) {
            say(
                Health::Warn,
                "sound from the network was missing in the last minute".into(),
            );
        }
        if self.broken.rose(now, status.broken) {
            say(
                Health::Bad,
                "an insert gave back broken sound in the last minute; it was silenced".into(),
            );
        }
        let missed = status.chains.iter().map(|chain| chain.missed).sum();
        if self.missed.rose(now, missed) {
            say(
                Health::Warn,
                "plug-ins were late in the last minute; the sound without them was heard".into(),
            );
        }
        found.sort_by_key(|(health, _)| std::cmp::Reverse(*health));
        status.health = found.first().map_or(Health::Ok, |(health, _)| *health);
        status.problems = found.into_iter().map(|(_, text)| text).collect();
    }
}

fn device(dante: &DanteStatus, say: &mut impl FnMut(Health, String)) {
    let why = dante.error.as_deref().unwrap_or("no reason is known yet");
    match dante.state {
        DeviceState::Waiting => say(
            Health::Bad,
            format!("the Dante device waits for the network: {why}"),
        ),
        DeviceState::Retrying => say(
            Health::Bad,
            format!("the Dante device does not start: {why}"),
        ),
        DeviceState::Running if !dante.clock => say(
            Health::Bad,
            "there is no clock on the Dante network, so nothing is sent".into(),
        ),
        DeviceState::Running => {}
    }
    if dante.other_ports {
        say(
            Health::Warn,
            "another program has the mixer's own control ports; the mixer runs on others, and a \
             Dante program that starts now may find its own taken"
                .into(),
        );
    }
}

/// The strips that are silent whatever their mute says, and why.
pub(crate) type Silent = BTreeMap<String, Silenced>;

/// The strips that should be heard: open, and their submaster too, and nothing
/// keeps them silent.
pub(crate) fn open<'a>(
    desk: &'a Desk,
    state: &'a State,
    silenced: &'a Silent,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let strips = opened(desk, state);
    strips.filter(|(place, _)| !silenced.contains_key(&desk.strips[*place].id))
}

/// The strips that somebody opened, and their submaster.
fn opened<'a>(desk: &'a Desk, state: &'a State) -> impl Iterator<Item = (usize, usize)> + 'a {
    desk.strips.iter().enumerate().filter_map(|(place, strip)| {
        let set = state.strips.get(&strip.id)?;
        let submaster = state.submasters.get(&strip.submaster)?;
        let source = strip.sources.iter().position(|s| s.id == set.source)?;
        (!set.muted && !submaster.muted).then_some((place, source))
    })
}

fn named(desk: &Desk, strip: usize, source: usize) -> String {
    let strip = desk.strips.get(strip);
    let source = strip.and_then(|strip| strip.sources.get(source));
    format!(
        "{} ({})",
        strip.map_or("?", |s| &s.name),
        source.map_or("?", |s| &s.name)
    )
}

/// The strips that would be heard if somebody knew that they may be.
fn unknown(desk: &Desk, state: &State, silenced: &Silent, say: &mut impl FnMut(Health, String)) {
    for (place, _) in opened(desk, state) {
        let strip = &desk.strips[place];
        if let (Some(Silenced::Unknown), Some(service)) =
            (silenced.get(&strip.id), &strip.silent_while)
        {
            say(
                Health::Warn,
                format!(
                    "{} is open and silent: nobody knows whether {} runs at {}",
                    strip.name, service.service, service.at
                ),
            );
        }
    }
}

fn sources(
    desk: &Desk,
    state: &State,
    silenced: &Silent,
    dante: &DanteStatus,
    say: &mut impl FnMut(Health, String),
) {
    if dante.state != DeviceState::Running {
        return;
    }
    for (place, nth) in open(desk, state, silenced) {
        let strip = desk.strips.get(place);
        let source = strip.and_then(|strip| strip.sources.get(nth));
        let channels = source.map_or(&[][..], |source| &source.channels);
        let silent = channels.iter().any(|label| {
            let channel = dante.receive.iter().find(|r| r.label == *label);
            channel.is_none_or(|channel| !channel.receiving)
        });
        if silent {
            let name = named(desk, place, nth);
            say(
                Health::Warn,
                format!("{name} is open, and nothing comes from the network for it"),
            );
        }
    }
}

fn plugins(chain: &ChainStatus, say: &mut impl FnMut(Health, String)) {
    let at = &chain.insert.at;
    let why = chain.problem.as_deref().unwrap_or("no reason is known");
    match chain.state {
        ChainState::Failed => say(
            Health::Bad,
            format!("the plug-ins of {at} do not run, the sound goes past them: {why}"),
        ),
        ChainState::Starting => say(
            Health::Warn,
            format!("the plug-ins of {at} start, the sound goes past them until then"),
        ),
        ChainState::Off => say(
            Health::Warn,
            format!("the plug-ins of {at} are switched off"),
        ),
        ChainState::Running => {}
    }
}

fn waits(
    desk: &Desk,
    state: &State,
    silenced: &Silent,
    waits: &[Vec<f64>],
    say: &mut impl FnMut(Health, String),
) {
    for (place, nth) in open(desk, state, silenced) {
        let wait = waits.get(place).and_then(|strip| strip.get(nth));
        if let Some(wait) = wait.filter(|wait| **wait < 0.0) {
            let name = named(desk, place, nth);
            say(
                Health::Bad,
                format!("{name} is heard {:.1} ms too late", -wait),
            );
        }
    }
}

/// What somebody has to look at where the sound comes from.
fn inputs(
    desk: &Desk,
    state: &State,
    silenced: &Silent,
    cut: &[Vec<bool>],
    added_db: &[f64],
    say: &mut impl FnMut(Health, String),
) {
    for (place, nth) in open(desk, state, silenced) {
        let is_cut = cut.get(place).and_then(|strip| strip.get(nth));
        if is_cut.is_some_and(|cut| *cut) {
            let name = named(desk, place, nth);
            say(
                Health::Warn,
                format!("{name} comes too loud and is cut off: turn it down at its source"),
            );
        }
        let added = added_db.get(place).copied().unwrap_or_default();
        // To a tenth, as it is told.
        if added.abs() >= AUTO_DB + 0.05 {
            let name = named(desk, place, nth);
            say(
                Health::Warn,
                format!(
                    "AUTO adds {added:+.1} dB to {name}: look at the microphone, it seems to be another one"
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{
        InsertId, Place, Receiving, Service, SourceView, StripState, StripView, SubmasterState,
        SubmasterView,
    };

    /// One strip with a source on the channels `L` and `R`, everything open.
    fn site() -> (Desk, State) {
        let desk = Desk {
            submasters: vec![SubmasterView {
                id: "speech".into(),
                name: "Speech".into(),
                ..SubmasterView::default()
            }],
            strips: vec![StripView {
                id: "voice".into(),
                name: "Voice".into(),
                submaster: "speech".into(),
                sources: vec![SourceView {
                    id: "cable".into(),
                    name: "Cable".into(),
                    channels: vec!["L".into(), "R".into()],
                    ..SourceView::default()
                }],
                ..StripView::default()
            }],
            ..Desk::default()
        };
        let mut state = State::default();
        let strip = StripState {
            auto: false,
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: "cable".into(),
            sources: Default::default(),
            point_lufs: None,
        };
        let submaster = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        state.strips.insert("voice".into(), strip);
        state.submasters.insert("speech".into(), submaster);
        (desk, state)
    }

    fn good() -> Status {
        let receive = ["L", "R"].map(|label| Receiving {
            label: label.into(),
            receiving: true,
            ..Receiving::default()
        });
        Status {
            dante: Some(DanteStatus {
                state: DeviceState::Running,
                clock: true,
                receive: receive.into(),
                ..DanteStatus::default()
            }),
            waits_ms: vec![vec![0.0]],
            ..Status::default()
        }
    }

    fn judged(judge: &mut Judge, at: Instant, mut status: Status) -> (Health, Vec<String>) {
        let (desk, state) = site();
        judge.judge(at, &desk, &state, &[], &mut status);
        (status.health, status.problems)
    }

    /// What is said about `status` when nothing was before.
    fn said(status: Status) -> (Health, Vec<String>) {
        judged(&mut Judge::default(), Instant::now(), status)
    }

    fn with(change: impl FnOnce(&mut DanteStatus)) -> Status {
        let mut status = good();
        change(status.dante.as_mut().unwrap());
        status
    }

    #[test]
    fn nothing_is_said_when_all_is_well() {
        assert_eq!(said(good()), (Health::Ok, vec![]));
        // Another channel is of no concern to who does not hear it.
        let spare = |dante: &mut DanteStatus| dante.receive.insert(0, Receiving::default());
        assert_eq!(said(with(spare)), (Health::Ok, vec![]));
        assert_eq!(said(Status::default()), (Health::Ok, vec![]));
    }

    #[test]
    fn a_device_that_does_not_send_is_bad() {
        let text = |status| {
            let (health, problems) = said(status);
            assert_eq!((health, problems.len()), (Health::Bad, 1), "{problems:?}");
            problems.into_iter().next().unwrap()
        };
        assert_eq!(
            text(with(|dante| dante.state = DeviceState::Waiting)),
            "the Dante device waits for the network: no reason is known yet"
        );
        let refused = with(|dante| {
            dante.state = DeviceState::Retrying;
            dante.error = Some("the port is taken".into());
        });
        assert_eq!(
            text(refused),
            "the Dante device does not start: the port is taken"
        );
        assert!(text(with(|dante| dante.clock = false)).starts_with("there is no clock"));
    }

    #[test]
    fn ports_that_another_program_should_have_are_told() {
        let (health, problems) = said(with(|dante| dante.other_ports = true));
        assert_eq!((health, problems.len()), (Health::Warn, 1), "{problems:?}");
        assert!(problems.first().unwrap().contains("control ports"));
    }

    #[test]
    fn an_open_strip_without_sound_from_the_network_is_told() {
        let silent = || {
            with(|dante| {
                if let Some(right) = dante.receive.last_mut() {
                    right.receiving = false;
                }
            })
        };
        let text = "Voice (Cable) is open, and nothing comes from the network for it";
        assert_eq!(said(silent()), (Health::Warn, vec![text.into()]));
        assert_eq!(said(with(|d| d.receive.clear())).1, [text]);

        // Muted, itself or its submaster, it is nobody's concern.
        let (desk, open) = site();
        for submaster in [false, true] {
            let mut state = open.clone();
            if submaster {
                state.submasters.get_mut("speech").unwrap().muted = true;
            } else {
                state.strips.get_mut("voice").unwrap().muted = true;
            }
            let mut status = silent();
            status.waits_ms = vec![vec![-5.0]];
            Judge::default().judge(Instant::now(), &desk, &state, &[], &mut status);
            assert_eq!(status.health, Health::Ok);
        }
    }

    #[test]
    fn a_strip_that_is_kept_silent_is_nobodys_concern_unless_nobody_knows_why() {
        let (mut desk, mut state) = site();
        desk.strips[0].silent_while = Some(Service {
            at: "camera:8893".into(),
            service: "talk".into(),
            says: "they talk".into(),
        });
        let said = |state: &State, why: Option<Silenced>| {
            let mut status = with(|dante| dante.receive.clear());
            status.waits_ms = vec![vec![-5.0]];
            status.cut = vec![vec![true]];
            status.silenced = why.map(|why| ("voice".into(), why)).into_iter().collect();
            Judge::default().judge(Instant::now(), &desk, state, &[12.0], &mut status);
            (status.health, status.problems)
        };
        let (health, problems) = said(&state, None);
        assert_eq!((health, problems.len()), (Health::Bad, 4), "{problems:?}");
        assert_eq!(said(&state, Some(Silenced::Runs)), (Health::Ok, vec![]));
        let text = "Voice is open and silent: nobody knows whether talk runs at camera:8893";
        let unknown = Some(Silenced::Unknown);
        assert_eq!(said(&state, unknown), (Health::Warn, vec![text.into()]));
        // Switched off it is silent like all the others.
        let mut off = Status {
            silenced: [("voice".into(), Silenced::Unknown)].into(),
            ..Status::default()
        };
        Judge::default().judge(Instant::now(), &desk, &state, &[], &mut off);
        assert_eq!((off.health, off.problems), (Health::Ok, vec![]));
        // Muted it would be silent anyway.
        state.strips.get_mut("voice").unwrap().muted = true;
        assert_eq!(said(&state, unknown), (Health::Ok, vec![]));
    }

    #[test]
    fn a_source_that_cannot_be_in_time_is_bad() {
        let late = Status {
            waits_ms: vec![vec![-12.34]],
            ..good()
        };
        let text = "Voice (Cable) is heard 12.3 ms too late";
        assert_eq!(said(late), (Health::Bad, vec![text.into()]));
    }

    #[test]
    fn chains_say_how_they_are_and_the_worst_comes_first() {
        let chain = |strip: &str, state, problem: Option<&str>| ChainStatus {
            insert: InsertId {
                at: Place::Strip(strip.into()),
                nth: 0,
            },
            state,
            latency_ms: 0.0,
            problem: problem.map(str::to_owned),
            restarts: 0,
            missed: 0,
            dry: 0,
            window: None,
            plugins: Vec::new(),
        };
        let status = Status {
            chains: vec![
                chain("a", ChainState::Running, Some("it ended once")),
                chain("b", ChainState::Off, None),
                chain("c", ChainState::Starting, None),
                chain("d", ChainState::Failed, Some("it ended")),
            ],
            ..good()
        };
        let (health, problems) = said(status);
        assert_eq!(health, Health::Bad);
        assert_eq!(
            problems,
            [
                "the plug-ins of the strip \"d\" do not run, the sound goes past them: it ended",
                "the plug-ins of the strip \"b\" are switched off",
                "the plug-ins of the strip \"c\" start, the sound goes past them until then",
            ]
        );
    }

    #[test]
    fn a_sound_thread_that_is_behind_is_told_from_half_of_its_time_on() {
        let told = |behind_us, in_hand_us| {
            let mut status = good();
            let dante = status.dante.as_mut().unwrap();
            (dante.behind_us, dante.in_hand_us) = (behind_us, in_hand_us);
            // Blocks that take long are none of it.
            (dante.overruns, dante.longest_us) = (1_000, 9_000);
            said(status)
        };
        for quiet in [(0, 40_000), (20_000, 40_000), (9_000, 0)] {
            assert_eq!(told(quiet.0, quiet.1), (Health::Ok, vec![]));
        }
        assert_eq!(
            told(23_456, 40_000),
            (
                Health::Warn,
                vec![
                    "the sound thread was 23 ms behind within a minute; \
                     from 40 ms on sound is lost"
                        .to_string()
                ]
            )
        );
    }

    #[test]
    fn what_was_lost_is_told_for_a_minute() {
        type Change = fn(&mut Status, u64);
        let cases: [(Change, Health, &str); 4] = [
            (
                |status, n| status.dante.as_mut().unwrap().lost_blocks = n,
                Health::Bad,
                "blocks of the stream were not ready in time",
            ),
            (
                |status, n| status.lost_frames = n,
                Health::Warn,
                "sound from the network was missing",
            ),
            (
                |status, n| status.broken = n,
                Health::Bad,
                "an insert gave back broken sound",
            ),
            (
                |status, n| {
                    status.chains = vec![ChainStatus {
                        insert: InsertId {
                            at: Place::Strip("voice".into()),
                            nth: 0,
                        },
                        state: ChainState::Running,
                        latency_ms: 0.0,
                        problem: None,
                        restarts: 0,
                        missed: n,
                        dry: 0,
                        window: None,
                        plugins: Vec::new(),
                    }];
                },
                Health::Warn,
                "plug-ins were late",
            ),
        ];
        let start = Instant::now();
        for (change, health, text) in cases {
            let mut judge = Judge::default();
            let mut at = |second, count| {
                let mut status = good();
                change(&mut status, count);
                judged(&mut judge, start + Duration::from_secs(second), status)
            };
            assert_eq!(at(0, 0).0, Health::Ok);
            let (now, problems) = at(10, 3);
            assert_eq!((now, problems.len()), (health, 1));
            assert!(problems[0].starts_with(text), "{problems:?}");
            assert_eq!(at(69, 3).0, health);
            assert_eq!(at(70, 3).0, Health::Ok);
            // Started anew, it counts from the beginning.
            assert_eq!(at(80, 0).0, Health::Ok);
            assert_eq!(at(90, 1).0, health);
        }
    }

    #[test]
    fn a_microphone_that_needs_a_look_is_said() {
        let (desk, mut state) = site();
        let said = |state: &State, cut: bool, added: f64| {
            let mut status = good();
            status.cut = vec![vec![cut]];
            Judge::default().judge(Instant::now(), &desk, state, &[added], &mut status);
            (status.health, status.problems)
        };
        assert_eq!(said(&state, false, 6.04), (Health::Ok, Vec::new()));
        let (health, problems) = said(&state, true, -6.06);
        assert_eq!(health, Health::Warn);
        assert_eq!(
            problems,
            [
                "Voice (Cable) comes too loud and is cut off: turn it down at its source",
                "AUTO adds -6.1 dB to Voice (Cable): look at the microphone, it seems to be another one",
            ]
        );
        assert_eq!(said(&state, false, 12.0).1.len(), 1);
        // Nobody hears it.
        state.strips.get_mut("voice").unwrap().muted = true;
        assert_eq!(said(&state, true, 12.0), (Health::Ok, Vec::new()));
    }

    #[test]
    fn that_a_sound_was_cut_off_is_known_for_a_minute() {
        let begun = Instant::now();
        let at = |seconds| begun + Duration::from_secs(seconds);
        let mut cut = Cut::default();
        assert!(cut.lately(begun).is_empty());
        cut.look(at(0), &[vec![false, true], vec![true]]);
        cut.look(at(30), &[vec![false, false], vec![true]]);
        assert_eq!(cut.lately(at(59)), [vec![false, true], vec![true]]);
        assert_eq!(cut.lately(at(60)), [vec![false, false], vec![true]]);
        assert_eq!(cut.lately(at(90)), [vec![false, false], vec![false]]);
    }
}
