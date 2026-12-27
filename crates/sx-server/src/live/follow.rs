//! Keeps the faders of Ableton Live and those of smixer the same, as long as
//! both mix the same sources: to compare them, and so that Live is a way back.
//!
//! The control script in Live serves many at once. This is one more beside
//! fohmixer's hub: it asks for the volume, the mute and the pan of every track
//! that the site file names, and is told each change of them. Whoever has the
//! hub leads. As long as the hub is at Live, the engine does what is done
//! there, and in Live nothing is changed but what a page of smixer asks of a
//! fader: it goes to Live, and from there to the engine, so that the page is of
//! use also when the engine is gone and the stream comes from Live. While the
//! hub is here, Live is given what is done here, and when it goes, Live is
//! handed the mix as people worked with it here until then. What Live has does
//! not count before that: a hub that is only started anew must open no
//! microphone. What pages move while Live is away, Live is handed when it is
//! back, too.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fohmixer_proto::path::escape_name;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use sx_proto::{Command, Fader, LiveView, State};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, client_async};

use super::Live;
use super::moment::{change, place, stands};
use super::set::Is;
use super::site::{Section, Track};
use crate::engine::{Answer, Pending};
use crate::lock;

/// Who moves a fader, in the engine's log.
const WHO: &str = "Live";
/// How long until it is tried again.
const AGAIN: Duration = Duration::from_secs(1);
/// What a page asks of Live goes under this name.
const PAGE: &str = "page";
/// The script says something ten times a second.
const SILENT: Duration = Duration::from_secs(5);
/// How often Live is given what is new, at most.
const PACE: Duration = Duration::from_millis(100);
/// A page whose move Live has taken hears of it once it is done here too, and
/// after so long in any case: its next value is for Live as well, and an engine
/// that hangs must not hold it up.
const HERE_TOO: Duration = Duration::from_secs(1);
/// The site file names Live, and it is not there.
const GONE: LiveView = LiveView {
    leads: false,
    gone: true,
};
/// A volume that is no further away is the same: 0.02 dB. The place of a fader
/// that somebody moved on smixer's page is worked out of its dB.
const HAIR: f64 = 0.0005;

/// Why Live is not followed any more.
#[derive(Debug, thiserror::Error)]
enum Ended {
    #[error("{0}")]
    Connection(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("it says nothing")]
    Silent,
    #[error("it is gone")]
    Gone,
    #[error("that is a smixer, not Live")]
    Smixer,
    #[error("a track is there no more")]
    Track,
}

/// Something in Live that is followed: what it stands for, and where it is.
struct Followed {
    is: Is,
    property: &'static str,
    target: String,
}

impl Followed {
    /// The command that has it say `value`.
    fn set(&self, value: &Value) -> Value {
        json!({
            "target": self.target,
            "name": "set_prop",
            "args": { "prop": self.property, "value": value },
        })
    }
}

fn followed(tracks: &[Track]) -> Vec<Followed> {
    let mut all = Vec::new();
    for track in tracks {
        let target = format!("live_set tracks[name={}]", escape_name(&track.name));
        all.push(Followed {
            is: Is::Volume(Some(track.of.clone())),
            property: "value",
            target: format!("{target} mixer_device volume"),
        });
        if let Fader::Strip(strip) = &track.of {
            all.push(Followed {
                is: Is::Pan(Some(strip.clone())),
                property: "value",
                target: format!("{target} mixer_device panning"),
            });
        }
        all.push(Followed {
            is: Is::Mute(track.of.clone()),
            property: "mute",
            target,
        });
    }
    all
}

/// What a page asks of a fader, as Live takes it.
fn wanted(command: &Command) -> Option<(Is, Value)> {
    Some(match command {
        Command::Fader { of, db } => (Is::Volume(Some(of.clone())), place(*db).into()),
        Command::Mute { of, muted } => (Is::Mute(of.clone()), (*muted).into()),
        Command::Pan { strip, pan } => (Is::Pan(Some(strip.clone())), (*pan).into()),
        _ => return None,
    })
}

/// Has `state` say what a command does.
fn set(state: &mut State, command: &Command) {
    let (of, db, mute) = match command {
        Command::Fader { of, db } => (of, Some(*db), None),
        Command::Mute { of, muted } => (of, None, Some(*muted)),
        Command::Pan { strip, pan } => {
            if let Some(strip) = state.strips.get_mut(strip) {
                strip.pan = *pan;
            }
            return;
        }
        _ => return,
    };
    let fader = match of {
        Fader::Strip(id) => {
            let strip = state.strips.get_mut(id);
            strip.map(|strip| (&mut strip.fader_db, &mut strip.muted))
        }
        Fader::Submaster(id) => {
            let submaster = state.submasters.get_mut(id);
            submaster.map(|submaster| (&mut submaster.fader_db, &mut submaster.muted))
        }
    };
    if let Some((fader_db, muted)) = fader {
        *fader_db = db.unwrap_or(*fader_db);
        *muted = mute.unwrap_or(*muted);
    }
}

/// What Live is to do because of a page.
struct Given {
    by: String,
    nth: usize,
    value: Value,
    /// What it was here when Live was given it.
    was: Value,
    /// Nobody waits for what Live is handed.
    answer: Option<Answer>,
}

/// The connection to Live, for whoever has something for it.
struct There {
    give: mpsc::UnboundedSender<Given>,
    /// Which of the followed Live has.
    has: Vec<bool>,
}

/// Between Live and everyone else, now.
#[derive(Default)]
struct Now {
    /// Live, while it is there.
    there: Option<There>,
    /// Whether a hub has led here, and Live has not been handed the mix since.
    led: bool,
    /// What pages moved last while Live was away and no hub here.
    missed: BTreeMap<usize, Value>,
}

/// What is followed, and how it stands.
pub(super) struct Follows {
    all: Vec<Followed>,
    now: Mutex<Now>,
}

impl Follows {
    pub fn of(section: &Section) -> Self {
        Self {
            all: followed(&section.tracks),
            now: Mutex::default(),
        }
    }

    /// From now on what is here counts, until Live is handed it.
    pub fn hub_comes(&self) {
        let mut now = lock(&self.now);
        now.led = true;
        // It moves them on.
        now.missed.clear();
    }

    fn is_led(&self) -> bool {
        lock(&self.now).led
    }

    /// Gives Live what is asked; nothing when it is not there, or not the one
    /// whom it concerns. When it is not there, and the engine `mixes` and will do
    /// it, Live is given it later.
    pub fn give(&self, by: &str, command: &Command, mixes: bool) -> Option<Pending> {
        let (is, value) = wanted(command)?;
        let nth = self.all.iter().position(|it| it.is == is)?;
        let mut now = lock(&self.now);
        let Some(there) = &now.there else {
            if mixes {
                now.missed.insert(nth, value);
            }
            return None;
        };
        if !there.has[nth] {
            return None;
        }
        let (answer, answered) = oneshot::channel();
        let given = Given {
            by: by.to_owned(),
            nth,
            value,
            was: Value::Null,
            answer: Some(answer),
        };
        there.give.send(given).ok()?;
        Some(Pending::of_live(answered))
    }
}

/// Goes with Live, or has Live go with smixer, for ever; for ever nothing when
/// the site file does not ask for it.
pub(super) async fn follow(live: &Live) {
    let Some(port) = live.section.follow else {
        return std::future::pending().await;
    };
    live.engine.tell_live(Some(GONE));
    let mut last = String::new();
    loop {
        let ended = match listen(live, port).await {
            Ok(never) => match never {},
            Err(ended) => ended.to_string(),
        };
        lock(&live.follows.now).there = None;
        live.engine.tell_live(Some(GONE));
        if ended != last {
            tracing::warn!(port, why = ended, "Live is not followed");
            last = ended;
        }
        tokio::time::sleep(AGAIN).await;
    }
}

type Script = WebSocketStream<TcpStream>;

/// The next message of the script, which was heard last at `heard`.
async fn next(script: &mut Script, heard: &mut Instant) -> Result<Value, Ended> {
    loop {
        let message = timeout_at(*heard + SILENT, script.next()).await;
        let message = message.map_err(|_| Ended::Silent)?.ok_or(Ended::Gone)??;
        *heard = Instant::now();
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text).unwrap_or_default());
        }
    }
}

/// Follows or leads until the connection ends.
async fn listen(live: &Live, port: u16) -> Result<std::convert::Infallible, Ended> {
    let followed = &live.follows.all;
    let to = (Ipv4Addr::LOCALHOST, port);
    let stream = TcpStream::connect(to).await;
    let stream = stream.map_err(tokio_tungstenite::tungstenite::Error::Io)?;
    let greeted = timeout(
        SILENT,
        client_async(format!("ws://127.0.0.1:{port}/"), stream),
    )
    .await;
    let (mut script, _) = greeted.map_err(|_| Ended::Silent)??;
    let mut heard = Instant::now();
    let greeting = next(&mut script, &mut heard).await?;
    let version = greeting["data"]["live_version"].as_str();
    if version.is_some_and(|version| version.starts_with(super::set::NAME)) {
        return Err(Ended::Smixer);
    }

    let asks = followed.iter().map(|it| {
        json!({ "target": it.target, "name": "add_listener", "args": { "prop": it.property } })
    });
    let asks = json!({ "uuid": "follow", "commands": asks.collect::<Vec<_>>() });
    script.send(Message::text(asks.to_string())).await?;
    let answers = loop {
        let message = next(&mut script, &mut heard).await?;
        if message["event"] == "result" {
            break message;
        }
    };
    let mut keys = HashMap::<String, usize>::new();
    let mut theirs = vec![Value::Null; followed.len()];
    for (nth, it) in followed.iter().enumerate() {
        let answer = &answers["data"][nth];
        if let Some(key) = answer["data"]["key"].as_str() {
            keys.insert(key.to_owned(), nth);
            theirs[nth] = answer["data"]["value"].clone();
        } else {
            let why = answer["error"].as_str().unwrap_or_default();
            tracing::error!(target = it.target, why, "Live has nothing to follow there");
        }
    }
    tracing::info!(port, version, values = keys.len(), "Live is followed");

    let mut faders = Faders {
        live,
        followed,
        theirs,
        asked: VecDeque::new(),
        given: None,
        taken: HashMap::new(),
        telling: Arc::default(),
    };
    let (give, mut given) = mpsc::unbounded_channel::<Given>();
    let has = faders.theirs.iter().map(|value| !value.is_null()).collect();
    // Whatever a page asks from now on comes after what Live missed.
    let missed = {
        let mut now = lock(&live.follows.now);
        now.there = Some(There { give, has });
        std::mem::take(&mut now.missed)
    };
    let mut mixes = live.engine.mixes();
    // Only once the engine has done what Live said.
    let mut mixing = *mixes.borrow_and_update();
    // A Live that comes back while smixer leads has the faders of its file.
    if !live.is_asked() {
        faders.agree(&mut script, missed).await?;
    }
    let mut pace = interval(PACE);
    pace.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Since when Live owes an answer to what it was given.
    let mut owes: Option<Instant> = None;
    loop {
        tokio::select! {
            biased;
            () = live.end.closed(), if live.follows.is_led() => {
                tracing::info!("smixer goes with Live");
                faders.agree(&mut script, BTreeMap::new()).await?;
            }
            // Before anything is written, what was heard counts.
            message = next(&mut script, &mut heard) => {
                let message = message?;
                if message["event"] == "result" {
                    let refused = refused(&message["data"]);
                    for why in &refused {
                        tracing::error!(why, "Live does not take a fader of smixer");
                    }
                    if message["uuid"] != PAGE {
                        owes = None;
                    } else if let Some((_, given)) = faders.asked.pop_front() {
                        if let Some(why) = refused.first() {
                            answer(given.answer, Err((*why).to_owned()));
                        } else {
                            faders.take(given).await;
                        }
                    }
                }
                if message["event"] != "values" {
                    continue;
                }
                for item in message["data"].as_array().into_iter().flatten() {
                    let Some(nth) = item["key"].as_str().and_then(|key| keys.get(key)) else {
                        continue;
                    };
                    if item.get("error").is_some() {
                        return Err(Ended::Track);
                    }
                    faders.hear(*nth, &item["value"]).await;
                }
            }
            changed = mixes.changed() => {
                changed.map_err(|_| Ended::Gone)?;
                // One that begins to mix knows only what it kept.
                mixing = *mixes.borrow_and_update();
                if mixing {
                    faders.tell_all().await;
                }
            }
            // Also when a hub has come here since it was asked: that is seen when
            // Live has taken it.
            Some(given) = given.recv() => faders.give(&mut script, given).await?,
            _ = pace.tick() => {
                let leads = !live.is_asked();
                live.engine.tell_live(Some(LiveView { leads, gone: false }));
                faders.stand_in();
                if faders.asked.front().is_some_and(|(since, _)| since.elapsed() >= SILENT) {
                    return Err(Ended::Silent);
                }
                if let Some(since) = owes {
                    if since.elapsed() >= SILENT {
                        return Err(Ended::Silent);
                    }
                    continue;
                }
                if leads || !mixing || !faders.is_told() {
                    continue;
                }
                let news = faders.news();
                if !news.is_empty() {
                    let news = json!({ "uuid": "lead", "commands": news }).to_string();
                    let sent = timeout(SILENT, script.send(Message::text(news))).await;
                    sent.map_err(|_| Ended::Silent)??;
                    owes = Some(Instant::now());
                }
            }
        }
    }
}

/// The page may be gone.
fn answer(to: Option<Answer>, done: Result<(), String>) {
    if let Some(to) = to {
        let _ = to.send(done);
    }
}

/// Why Live did not take something. It is not tried again before the fader
/// moves.
fn refused(answers: &Value) -> Vec<&str> {
    let answers = answers.as_array().into_iter().flatten();
    let refused = answers.filter(|answer| answer["ok"] != true);
    refused
        .map(|answer| answer["error"].as_str().unwrap_or_default())
        .collect()
}

/// The faders that both have.
struct Faders<'a> {
    live: &'a Live,
    followed: &'a [Followed],
    /// What Live said last; nothing for what it does not have.
    theirs: Vec<Value>,
    /// What Live was asked to take and has not answered yet, and since when; the
    /// oldest first.
    asked: VecDeque<(Instant, Given)>,
    /// What Live was given last, while smixer leads.
    given: Option<Vec<Value>>,
    /// What Live took last of what it was asked, and has not told yet.
    taken: HashMap<usize, Value>,
    /// Held by everything that the engine was told and has not answered yet.
    telling: Arc<()>,
}

impl Faders<'_> {
    /// Live says a value.
    async fn hear(&mut self, nth: usize, value: &Value) {
        self.theirs[nth] = value.clone();
        // Live tells what it took from a page too, with fewer digits.
        let taken = self.taken.remove(&nth);
        if taken.is_some_and(|taken| !is_another(&taken, value)) {
            return;
        }
        // While smixer leads, Live is not listened to; and what it is asked to
        // take is newer than what it tells before it has answered.
        if !self.live.follows.is_led() && self.on_its_way(nth).is_none() {
            self.tell(nth, value).await;
        }
    }

    /// What Live is asked to take there, and has not answered yet.
    fn on_its_way(&self, nth: usize) -> Option<&Value> {
        let mut asked = self.asked.iter().rev().map(|(_, given)| given);
        Some(&asked.find(|given| given.nth == nth)?.value)
    }

    /// Asks Live to take something.
    async fn give(&mut self, script: &mut Script, mut given: Given) -> Result<(), Ended> {
        given.was = self.here(given.nth);
        let (it, by, value) = (&self.followed[given.nth], &given.by, &given.value);
        tracing::info!(by, target = it.target, %value, "a fader of Live is moved");
        let ask = json!({ "uuid": PAGE, "commands": [it.set(value)] }).to_string();
        self.asked.push_back((Instant::now(), given));
        let sent = timeout(SILENT, script.send(Message::text(ask))).await;
        Ok(sent.map_err(|_| Ended::Silent)??)
    }

    /// Live leads from now on. Live is handed what it `missed`, and where a hub
    /// was here since it was told last, everything that is here; the rest is done
    /// as Live has it.
    async fn agree(
        &mut self,
        script: &mut Script,
        mut missed: BTreeMap<usize, Value>,
    ) -> Result<(), Ended> {
        self.given = None;
        // Looked at under the lock: a hub that comes just now is seen here, or
        // says so afterwards.
        let led = {
            let mut now = lock(&self.live.follows.now);
            std::mem::replace(&mut now.led, self.live.is_asked())
        };
        for nth in 0..self.followed.len() {
            let theirs = self.theirs[nth].clone();
            let ours = missed.remove(&nth).or_else(|| led.then(|| self.here(nth)));
            let Some(value) = ours else {
                self.tell(nth, &theirs).await;
                continue;
            };
            if is_another(&theirs, &value) {
                let given = Given {
                    by: "smixer".into(),
                    nth,
                    value,
                    was: Value::Null,
                    answer: None,
                };
                self.give(script, given).await?;
            }
        }
        Ok(())
    }

    /// Live took a value from a page: the page hears of it when it is so here too.
    async fn take(&mut self, given: Given) {
        let Given {
            nth,
            value,
            was,
            answer: to,
            ..
        } = given;
        self.theirs[nth] = value.clone();
        if let Some(given) = &mut self.given {
            given[nth] = value.clone();
        }
        // A hub that has come here meanwhile may have moved it on. That is newer,
        // and Live is given it.
        let moved_on = self.live.is_asked() && is_another(&was, &self.here(nth));
        let told = if moved_on {
            None
        } else {
            self.tell(nth, &value).await
        };
        self.taken.insert(nth, value);
        self.stand_in();
        tokio::spawn(async move {
            if let Some(told) = told {
                // What came of it, it has said itself.
                let _ = timeout(HERE_TOO, told).await;
            }
            answer(to, Ok(()));
        });
    }

    /// What it is here; nothing when the engine has no such thing.
    fn here(&self, nth: usize) -> Value {
        let state = self.live.engine.told().state.unwrap_or_default();
        let written = lock(&self.live.written);
        stands(&state, &written, &self.followed[nth].is).unwrap_or_default()
    }

    /// What counts: what Live is asked to take just now, or what it was given
    /// last while smixer leads, or what it says.
    fn counts(&self, nth: usize) -> &Value {
        let given = self.given.as_ref().map(|given| &given[nth]);
        let newer = self.on_its_way(nth).or(given);
        newer.unwrap_or(&self.theirs[nth])
    }

    /// Has the state of an engine that does not mix say what Live says: nobody
    /// else can tell what the faders are. Before that Live is handed what a hub
    /// did here last.
    fn stand_in(&self) {
        if self.live.follows.is_led() {
            return;
        }
        self.live.engine.stand_in(|state| {
            for (nth, it) in self.followed.iter().enumerate() {
                if let Ok(change) = change(it.property, &it.is, self.counts(nth)) {
                    set(state, &change.command);
                }
            }
        });
    }

    /// Has the engine do everything that counts.
    async fn tell_all(&self) {
        for nth in 0..self.followed.len() {
            self.tell(nth, self.counts(nth)).await;
        }
    }

    /// Has the engine do what was done in Live. While it does not mix it would
    /// refuse it; it is told when it does. What it is told one after the other
    /// it does one after the other; its answers are waited for elsewhere.
    async fn tell(&self, nth: usize, value: &Value) -> Option<JoinHandle<()>> {
        if value.is_null() {
            // Live has no such thing.
            return None;
        }
        let it = &self.followed[nth];
        let change = match change(it.property, &it.is, value) {
            Ok(change) => change,
            Err(why) => {
                tracing::error!(target = it.target, %value, %why, "Live says something unknown");
                return None;
            }
        };
        let engine = &self.live.engine;
        if !*engine.mixes().borrow() {
            return None;
        }
        if let Some((fader, volume, db)) = change.volume {
            // So that the fader has the very place it has in Live.
            lock(&self.live.written).remember(fader, volume, db);
        }
        let pending = engine.begin(WHO, change.command).await;
        let (target, value) = (it.target.clone(), value.clone());
        let telling = Arc::clone(&self.telling);
        Some(tokio::spawn(async move {
            let done = match pending {
                Ok(pending) => pending.wait().await,
                Err(why) => Err(why),
            };
            if let Err(why) = done {
                tracing::error!(target, %value, why, "the engine does not follow Live");
            }
            drop(telling);
        }))
    }

    /// Whether the engine has done all that it was told: only then it says what
    /// counts here.
    fn is_told(&self) -> bool {
        Arc::strong_count(&self.telling) == 1
    }

    /// The commands that give Live what is new here, while smixer leads. Only
    /// what changes here is given: a fader that somebody moves in Live, or that
    /// Live rounds, is not fought over.
    fn news(&mut self) -> Vec<Value> {
        let state = self.live.engine.told().state.unwrap_or_default();
        let begins = self.given.is_none();
        let given = self.given.get_or_insert_with(|| self.theirs.clone());
        let written = lock(&self.live.written);
        let mut news = Vec::new();
        for (it, given) in self.followed.iter().zip(given) {
            let ours = stands(&state, &written, &it.is).unwrap_or_default();
            if is_another(given, &ours) {
                news.push(it.set(&ours));
                *given = ours;
            }
        }
        if begins {
            tracing::info!(values = news.len(), "Live goes with smixer");
        }
        news
    }
}

/// Whether two values are more than a hair apart. What Live does not have is
/// never another one.
fn is_another(theirs: &Value, ours: &Value) -> bool {
    let number = |value: &Value| value.as_f64().or_else(|| value.as_bool().map(f64::from));
    let both = number(theirs).zip(number(ours));
    both.is_some_and(|(theirs, ours)| (theirs - ours).abs() > HAIR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hair_is_no_difference() {
        let is = |theirs: Value, ours: Value| is_another(&theirs, &ours);
        assert!(!is(json!(0.6), json!(0.6004)));
        assert!(is(json!(0.6), json!(0.6006)));
        assert!(is(json!(0.6), json!(0.5994)));
        assert!(!is(json!(0.0), json!(HAIR)));
        assert!(is(json!(false), json!(true)));
        assert!(!is(json!(true), json!(true)));
        // Live says a mute as a number, too.
        assert!(!is(json!(1), json!(true)));
        assert!(!is(Value::Null, json!(0.6)));
        assert!(!is(Value::Null, json!(true)));
    }

    #[test]
    fn what_live_does_not_take_has_a_reason() {
        let answers = json!([
            { "ok": true, "data": null },
            { "ok": false, "error": "Invalid value" },
            { "ok": false },
        ]);
        assert_eq!(refused(&answers), ["Invalid value", ""]);
        assert!(refused(&Value::Null).is_empty());
    }
}
