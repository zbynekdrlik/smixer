//! The mixer for the surfaces of other programs, such as the page of the
//! hall's mixer: its strips, their faders, mutes, pans and levels, in the
//! language that all mixers and surfaces of ours have (`wstack-mixer`).
//!
//! What is asked for goes to the engine as from the page, and what is told of
//! the strips is read from what the engine told last.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use sx_proto::{
    Command, Desk, FADER_MAX_DB, FADER_MIN_DB, Fader, KNOWS_AT_ONCE, SILENCE_DB, State, ToPage,
    Values,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{MissedTickBehavior, interval};
use wstack_mixer::serve::{self, Job, Keys, No, RampStep, Step};
use wstack_mixer::{
    Can, End, Kind, Level, Loudness, Muting, Now, Range, Reason, Strip, Value, What,
};

use crate::engine::{Engine, Told};
use crate::live::{self, Section};

/// What a fader on its way is given.
const RAMPS: Duration = Duration::from_millis(40);
/// Who it was when somebody moved something here and not on a surface.
const HERE: &str = "smixer";
/// Who it is for the engine, as one step moves the faders of several.
const RAMP: &str = "ramps";
const STREAM: &str = "stream";

/// A fader on its way.
#[derive(Debug)]
struct Ramp {
    of: Fader,
    from: Level,
    to: Level,
    ms: u32,
    by: String,
    began: Instant,
    /// What the engine was told last, in dB.
    last: f64,
}

/// The mixer's end of every surface.
pub(crate) struct Surfaces {
    engine: Arc<Engine>,
    /// By it surfaces find what they had while smixer stood in for Live.
    before: Option<Section>,
    desk: serve::Desk,
    jobs: UnboundedReceiver<Job>,
    /// What the list was made for, and its version.
    list: Option<(Desk, u64)>,
    ramps: BTreeMap<String, Ramp>,
}

impl Surfaces {
    pub fn new(engine: Arc<Engine>, before: Option<Section>) -> Self {
        let (desk, jobs) = serve::Desk::new("smixer", env!("CARGO_PKG_VERSION"));
        Self {
            engine,
            before,
            desk,
            jobs,
            list: None,
            ramps: BTreeMap::new(),
        }
    }

    /// Everything below `/api/v1`, for whoever has the key.
    pub fn router(&self, keys: Keys) -> Router {
        self.desk.router(keys, &[], Router::new())
    }

    /// Tells how the mixer is and does what is asked for, for ever.
    pub async fn work(mut self) {
        let (_, mut news) = self.engine.listen();
        self.look();
        let mut ramps = interval(RAMPS);
        ramps.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                news = news.recv() => match news.as_ref().map(|news| &*news.message) {
                    Ok(ToPage::Values(_)) => self.levels(),
                    Ok(
                        ToPage::Server(_) | ToPage::Desk(_) | ToPage::State(_) | ToPage::Status(_),
                    )
                    | Err(RecvError::Lagged(_)) => self.look(),
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                },
                // It ends with the last clone of the desk, which is here.
                Some(job) = self.jobs.recv() => match job {
                    _ if job.is_abandoned() => {}
                    Job::Step(step) => self.step(step).await,
                    Job::Ramp(ramp) => self.begin(ramp),
                    // The list is made here, and levels cost nothing. No strip says
                    // that it takes sound from a surface, so none is sent.
                    Job::List(_) | Job::Wanted(_) | Job::Play(_) => {}
                },
                _ = ramps.tick(), if !self.ramps.is_empty() => self.go_on().await,
            }
        }
    }

    /// How everything is now. It is not read from the news: an old one could
    /// come after what a surface did meanwhile.
    fn look(&mut self) {
        let told = self.engine.told();
        let ready = ready(&told);
        self.tell(told);
        // At last: whoever reads that it is ready asks for what is in the list.
        self.desk.ready(ready);
    }

    fn tell(&mut self, told: Told) {
        let (Some(desk), Some(state)) = (told.desk, told.state) else {
            return;
        };
        if self.list.as_ref().is_none_or(|(of, _)| *of != desk) {
            match self.desk.list("", strips(&desk, self.before.as_ref())) {
                Ok(version) => self.list = Some((desk, version)),
                Err(error) => return tracing::error!(error, "surfaces get no list of the strips"),
            }
        }
        let Some((desk, _)) = &self.list else {
            return;
        };
        for of in faders(desk) {
            if let Some(stands) = stands(&state, &of) {
                self.desk.now(&id(&of), |now| stands.tell(now));
            }
        }
    }

    fn levels(&self) {
        let Some((desk, version)) = &self.list else {
            return;
        };
        let levels = self.engine.look(|told| {
            let (_, values) = told.values.as_ref()?;
            let is_ours = told.desk.as_ref() == Some(desk);
            is_ours.then(|| levels(desk, told.state.as_ref()?, values))?
        });
        if let Some((peaks, loudness)) = levels {
            self.desk.peaks(*version, &peaks);
            self.desk.loudness(*version, &loudness);
        }
    }

    /// All of it is one change for the engine.
    async fn step(&mut self, step: Step) {
        for write in &step.writes {
            if matches!(write.what, What::Fader(_)) {
                self.end(&write.strip, End::Ended(step.by.clone()));
            }
        }
        let writes = step.writes.iter();
        let all = writes.map(|write| command(&write.strip, &write.what));
        let done = match all.collect() {
            Some(all) => self.engine.ask(&step.by, Command::AtOnce { all }).await,
            None => Err("it has nothing like this".into()),
        };
        let each = step.writes.iter().map(|write| match &done {
            Ok(()) => Ok(taken(&write.what)),
            Err(why) => Err(no(why.clone())),
        });
        let each = each.collect();
        step.answered(each);
    }

    fn begin(&mut self, asked: RampStep) {
        let told = self.engine.told();
        if let Err(why) = ready(&told) {
            return asked.refused(no(why));
        }
        let stands = fader(&asked.strip).zip(told.state).and_then(|(of, state)| {
            let stands = stands(&state, &of)?;
            Some((of, stands))
        });
        let Some((of, stands)) = stands else {
            return asked.refused(no("it has nothing like this".into()));
        };
        let ramp = Ramp {
            of,
            from: level(stands.db),
            to: asked.to,
            ms: asked.ms,
            by: asked.by.clone(),
            began: Instant::now(),
            last: stands.db,
        };
        tracing::info!(by = asked.by, strip = asked.strip, to = ?asked.to, ms = asked.ms, "a fader goes on its way");
        self.ramps.insert(asked.strip.clone(), ramp);
        asked.started();
    }

    /// Every fader on its way goes on a little. Whether somebody has moved one
    /// meanwhile is known to the engine alone: here it could be on its way.
    async fn go_on(&mut self) {
        let now = Instant::now();
        let mut all = Vec::new();
        let mut steps = Vec::new();
        for (strip, ramp) in &mut self.ramps {
            let passed = now.duration_since(ramp.began).as_secs_f64() * 1000.0;
            let ms = f64::from(ramp.ms);
            let to = ramp.to.on_the_way(ramp.from, FADER_MIN_DB, passed, ms);
            all.push(Command::Glide {
                of: ramp.of.clone(),
                from: std::mem::replace(&mut ramp.last, db(to)),
                db: db(to),
            });
            steps.push((strip.clone(), to, passed >= ms));
        }
        let done = self.engine.ask(RAMP, Command::AtOnce { all }).await;
        let state = self.engine.told().state;
        for (strip, to, is_there) in steps {
            let Some(ramp) = self.ramps.get(&strip) else {
                continue;
            };
            let stands = state.as_ref().and_then(|state| stands(state, &ramp.of));
            let end = match &done {
                Err(why) => Some(End::Failed(why.clone())),
                // Whoever moved it has it.
                Ok(()) if stands.is_none_or(|stands| stands.db != db(to)) => {
                    Some(End::Ended(HERE.into()))
                }
                Ok(()) => {
                    let fader = Value::by(to, &ramp.by);
                    self.desk.now(&strip, |now| now.fader = Some(fader));
                    is_there.then_some(End::Reached)
                }
            };
            if let Some(end) = end {
                self.end(&strip, end);
            }
        }
    }

    /// The fader is not on its way any more.
    fn end(&mut self, strip: &str, end: End) {
        if self.ramps.remove(strip).is_some() {
            self.desk.now(strip, |now| {
                if let Some(ramp) = &mut now.ramp {
                    ramp.end = Some(end);
                }
            });
        }
    }
}

/// Why it does not do its work.
fn ready(told: &Told) -> Result<(), String> {
    if told.server.engine.is_none() {
        return Err("the engine does not run".into());
    }
    if !told.knows(KNOWS_AT_ONCE) {
        return Err("the engine is older than the page: it has to be started anew".into());
    }
    match &told.status {
        Some(status) if !status.power => Err("the mixer is switched off".into()),
        Some(status) if status.dante.is_some() => Ok(()),
        status => {
            let problem = status.as_ref().and_then(|status| status.problems.first());
            Err(problem.cloned().unwrap_or("it starts".into()))
        }
    }
}

/// A strip and a submaster may have the same id in the site file.
fn id(of: &Fader) -> String {
    match of {
        Fader::Strip(id) => format!("strip:{id}"),
        Fader::Submaster(id) => format!("submaster:{id}"),
    }
}

fn fader(id: &str) -> Option<Fader> {
    let (kind, id) = id.split_once(':')?;
    match kind {
        "strip" => Some(Fader::Strip(id.into())),
        "submaster" => Some(Fader::Submaster(id.into())),
        _ => None,
    }
}

/// In the order in which surfaces have them, before the stream.
fn faders(desk: &Desk) -> Vec<Fader> {
    let strips = desk.strips.iter().map(|it| Fader::Strip(it.id.clone()));
    let submasters = desk.submasters.iter();
    strips
        .chain(submasters.map(|it| Fader::Submaster(it.id.clone())))
        .collect()
}

/// What surfaces get of the mixer.
fn strips(desk: &Desk, before: Option<&Section>) -> Vec<Strip> {
    let before = before.map(|section| live::names(desk, section));
    let before: HashMap<_, _> = before.into_iter().flatten().collect();
    let usual = |of: &Fader, name: &str| {
        let replaces = before.get(of);
        Strip {
            id: id(of),
            name: name.into(),
            channels: 2,
            replaces: replaces.map(|names| names.to_vec()).unwrap_or_default(),
            can: Can {
                fader: Some(Range::new(FADER_MIN_DB, FADER_MAX_DB)),
                mute: Some(Muting {}),
                ..Can::default()
            },
            meter_at: Some("behind the fader, and before the mute".into()),
            loudness: vec!["before the fader".into()],
            ..Strip::default()
        }
    };
    let strips = desk.strips.iter().map(|strip| {
        let mut it = usual(&Fader::Strip(strip.id.clone()), &strip.name);
        it.can.pan = Some(Range::new(-1.0, 1.0));
        it.into = vec![id(&Fader::Submaster(strip.submaster.clone()))];
        it
    });
    let submasters = desk.submasters.iter().map(|submaster| Strip {
        kind: Kind::Bus,
        into: vec![STREAM.into()],
        ..usual(&Fader::Submaster(submaster.id.clone()), &submaster.name)
    });
    // How loud it is, is corrected on the submaster that is off.
    let stream = Strip {
        id: STREAM.into(),
        kind: Kind::Output,
        name: "STREAM".into(),
        channels: 2,
        loudness: vec!["as it is sent".into()],
        ..Strip::default()
    };
    strips.chain(submasters).chain([stream]).collect()
}

/// How a fader stands.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stands {
    db: f64,
    muted: bool,
    /// A submaster has none.
    pan: Option<f64>,
}

fn stands(state: &State, of: &Fader) -> Option<Stands> {
    Some(match of {
        Fader::Strip(id) => {
            let it = state.strips.get(id)?;
            Stands {
                db: it.fader_db,
                muted: it.muted,
                pan: Some(it.pan),
            }
        }
        Fader::Submaster(id) => {
            let it = state.submasters.get(id)?;
            Stands {
                db: it.fader_db,
                muted: it.muted,
                pan: None,
            }
        }
    })
}

impl Stands {
    fn tell(self, now: &mut Now) {
        tell(&mut now.fader, level(self.db));
        tell(&mut now.mute, self.muted);
        if let Some(pan) = self.pan {
            tell(&mut now.pan, pan);
        }
    }
}

/// What a surface did is told already, with its name, when the engine says it.
fn tell<T: PartialEq>(known: &mut Option<Value<T>>, is: T) {
    let before = known.as_ref().and_then(Value::get);
    if before != Some(&is) {
        *known = Some(match before {
            Some(_) => Value::by(is, HERE),
            None => Value::is(is),
        });
    }
}

fn level(db: f64) -> Level {
    if db > FADER_MIN_DB {
        Level::Db(db)
    } else {
        Level::Down
    }
}

fn db(level: Level) -> f64 {
    match level {
        Level::Db(db) => db,
        Level::Down => FADER_MIN_DB,
    }
}

/// What the engine is asked for; the list lets nothing else through.
fn command(strip: &str, what: &What) -> Option<Command> {
    let of = fader(strip)?;
    Some(match (what, of) {
        (What::Fader(level), of) => Command::Fader { of, db: db(*level) },
        (What::Mute(muted), of) => Command::Mute { of, muted: *muted },
        (What::Pan(pan), Fader::Strip(strip)) => Command::Pan { strip, pan: *pan },
        _ => return None,
    })
}

/// What a write came to.
fn taken(what: &What) -> What {
    match what {
        What::Fader(to) => What::Fader(level(db(*to))),
        what => what.clone(),
    }
}

fn no(why: String) -> No {
    No {
        code: Reason::Failed,
        message: why,
    }
}

/// The peaks and the loudness of everything, in the order of the list.
fn levels(desk: &Desk, state: &State, values: &Values) -> Option<(Vec<f32>, Vec<Loudness>)> {
    let sounds = values.strips.iter().map(|it| &it.sound);
    let sounds: Vec<_> = sounds.chain(&values.submasters).collect();
    let faders = faders(desk);
    if sounds.len() != faders.len() {
        return None;
    }
    let (mut peaks, mut loud) = (Vec::new(), Vec::new());
    for (sound, of) in sounds.into_iter().zip(&faders) {
        let stands = stands(state, of)?;
        peaks.extend(sound.shown(stands.db, stands.muted));
        loud.push(sound.loud);
    }
    let stream = &values.stream.sound;
    peaks.extend(stream.peak);
    loud.push(stream.loud);
    // Silence has no number here.
    for peak in &mut peaks {
        if *peak <= SILENCE_DB {
            *peak = f32::NEG_INFINITY;
        }
    }
    let loud = loud.into_iter().map(|loud| Loudness {
        short: loud.short_term.unwrap_or(f32::NEG_INFINITY),
        voice: loud.voice.unwrap_or(f32::NEG_INFINITY),
    });
    Some((peaks, loud.collect()))
}

#[cfg(test)]
mod tests {
    use sx_proto::{StripState, StripView, SubmasterState, SubmasterView};

    use super::*;

    #[test]
    fn a_strip_and_a_submaster_of_one_name_are_two() {
        let (strip, submaster) = (Fader::Strip("band".into()), Fader::Submaster("band".into()));
        assert_eq!(id(&strip), "strip:band");
        assert_eq!(id(&submaster), "submaster:band");
        // An id may have whatever the site file gives it.
        for of in [strip, submaster, Fader::Strip("a:b".into())] {
            assert_eq!(fader(&id(&of)), Some(of));
        }
        assert_eq!((fader(STREAM), fader("band:strip")), (None, None));
    }

    #[test]
    fn nothing_is_told_as_long_as_the_levels_do_not_fit() {
        let strip = StripState {
            fader_db: -3.0,
            pan: 0.0,
            muted: false,
            source: String::new(),
            sources: BTreeMap::new(),
            point_lufs: None,
            auto: false,
        };
        let submaster = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        let desk = Desk {
            strips: vec![StripView {
                id: "a".into(),
                ..StripView::default()
            }],
            submasters: vec![SubmasterView {
                id: "b".into(),
                ..SubmasterView::default()
            }],
            ..Desk::default()
        };
        let state = State {
            strips: [("a".into(), strip)].into(),
            submasters: [("b".into(), submaster)].into(),
            ..State::default()
        };
        let values = Values {
            strips: vec![Default::default()],
            submasters: vec![Default::default()],
            ..Values::default()
        };
        let (peaks, loudness) = levels(&desk, &state, &values).unwrap();
        // Each strip has two sides and one place of its loudness.
        let list = strips(&desk, None);
        let sides = list.iter().map(|strip| usize::from(strip.channels));
        assert_eq!(peaks.len(), sides.sum::<usize>());
        let places = list.iter().map(|strip| strip.loudness.len());
        assert_eq!(loudness.len(), places.sum::<usize>());
        assert_eq!(levels(&desk, &state, &Values::default()), None);
        assert_eq!(levels(&desk, &State::default(), &values), None);
    }
}
