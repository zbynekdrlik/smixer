//! What the rig's map sees and sets: the service contract
//! (`dstack-endpoint`'s module speaks it, this is what it says).
//!
//! Set from there is what belongs to the rig: which source a strip has, its
//! trims, how late it arrives, and which chains of plug-ins are heard. Faders
//! belong to whoever mixes.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use dstack_endpoint::contract::Service;
use serde_json::{Map, Value, json};
use sx_proto::{
    ChainState, Command, Desk, Health, InsertId, LATE_MS, Place, State, Status, TRIM_DB,
};
use tokio::runtime::Handle;
use tokio::sync::watch;
use wstack_https::Https;

use crate::engine::{Engine, Told};
use crate::hall::Hall;
use crate::helpers::ride::Would;
use crate::https;

/// The shape of the config. Raised when a field changes its meaning.
const SHAPE: u64 = 1;
/// How often, ten times a second, it is looked whether the mixer is switched,
/// before it is answered with what is there.
const SWITCHING: u32 = 150;

pub struct Rig {
    pub engine: Arc<Engine>,
    /// Where the engine's answers are waited for.
    pub runtime: Handle,
    /// What goes on in the hall, when the site says where that is heard.
    pub hall: Option<watch::Receiver<Hall>>,
    pub would: watch::Receiver<Would>,
    /// How it stands with the page under its public name, when it has one.
    pub https: watch::Receiver<Option<Https>>,
}

/// Makes the command that sets a value; `None` when it is of another kind.
type Set = dyn Fn(&Value) -> Option<Command>;

/// One thing that can be set.
struct Field {
    /// The object it is in, and its key there.
    group: &'static str,
    key: String,
    title: String,
    value: Value,
    /// What it may be, as a JSON schema says it.
    may: Value,
    set: Box<Set>,
}

/// The name a chain of plug-ins has in the config.
fn key(insert: &InsertId) -> String {
    let nth = insert.nth;
    match &insert.at {
        Place::Source { strip, source } => format!("source:{strip}/{source}:{nth}"),
        Place::Strip(strip) => format!("strip:{strip}:{nth}"),
        Place::Submaster(submaster) => format!("submaster:{submaster}:{nth}"),
    }
}

/// Everything that can be set, as it is now.
fn fields(desk: &Desk, state: &State, status: &Status) -> Vec<Field> {
    let mut fields = Vec::new();
    for strip in &desk.strips {
        let set = state.strips.get(&strip.id);
        if strip.sources.len() > 1
            && let Some(set) = set
        {
            let ids: Vec<&str> = strip.sources.iter().map(|s| s.id.as_str()).collect();
            let of = strip.id.clone();
            fields.push(Field {
                group: "source",
                key: strip.id.clone(),
                title: format!("{}: source", strip.name),
                value: json!(set.source),
                may: json!({ "type": "string", "enum": ids }),
                set: Box::new(move |value| {
                    Some(Command::Choose {
                        strip: of.clone(),
                        source: value.as_str()?.to_owned(),
                    })
                }),
            });
        }
        for source in &strip.sources {
            let over = set.and_then(|set| set.sources.get(&source.id));
            let (trim, late) = (over.and_then(|o| o.trim_db), over.and_then(|o| o.late_ms));
            let key = format!("{}/{}", strip.id, source.id);
            let of = (strip.id.clone(), source.id.clone());
            let from = of.clone();
            let number = |unit: &str, (from, to): (f64, f64)| json!({ "type": "number", "minimum": from, "maximum": to, "unit": unit });
            fields.push(Field {
                group: "trim_db",
                key: key.clone(),
                title: format!("{} ({}): trim", strip.name, source.name),
                value: json!(trim.unwrap_or(source.trim_db)),
                may: number("dB", TRIM_DB),
                set: Box::new(move |value| {
                    let (strip, source) = of.clone();
                    let db = value.as_f64()?;
                    Some(Command::Trim { strip, source, db })
                }),
            });
            fields.push(Field {
                group: "late_ms",
                key,
                title: format!("{} ({}): arrives later by", strip.name, source.name),
                value: json!(late.unwrap_or(source.late_ms)),
                may: number("ms", LATE_MS),
                set: Box::new(move |value| {
                    let (strip, source) = from.clone();
                    let ms = value.as_f64()?;
                    Some(Command::Late { strip, source, ms })
                }),
            });
        }
    }
    for chain in &status.chains {
        let insert = chain.insert.clone();
        fields.push(Field {
            group: "plugins",
            key: key(&insert),
            title: format!("The plug-ins of {}", insert.at),
            value: json!(chain.state != ChainState::Off),
            may: json!({ "type": "boolean" }),
            set: Box::new(move |value| {
                let (insert, on) = (insert.clone(), value.as_bool()?);
                Some(Command::Plugins { insert, on })
            }),
        });
    }
    fields
}

/// Whether a value is what the schema `may` allows.
fn allowed(may: &Value, value: &Value) -> bool {
    match may.get("type").and_then(Value::as_str) {
        Some("string") => {
            let of = may.get("enum").and_then(Value::as_array);
            of.is_some_and(|of| of.contains(value))
        }
        Some("number") => {
            let bound = |name: &str| may.get(name).and_then(Value::as_f64);
            value.as_f64().is_some_and(|number| {
                bound("minimum").is_none_or(|from| number >= from)
                    && bound("maximum").is_none_or(|to| number <= to)
            })
        }
        _ => value.is_boolean(),
    }
}

/// The config object of the fields.
fn config(fields: &[Field]) -> Value {
    let mut config = Map::new();
    config.insert("version".into(), json!(SHAPE));
    for field in fields {
        let group = config.entry(field.group).or_insert_with(|| json!({}));
        if let Some(group) = group.as_object_mut() {
            group.insert(field.key.clone(), field.value.clone());
        }
    }
    Value::Object(config)
}

/// What has to be done to get from `fields` to `asked`, or which field is
/// wrong. Nothing is done before all of it is looked at.
fn changes(fields: &[Field], asked: &Value) -> Result<Vec<Command>, String> {
    let asked = asked.as_object().ok_or("config: an object is expected")?;
    if asked.get("version") != Some(&json!(SHAPE)) {
        return Err(format!("version: {SHAPE} is expected"));
    }
    for (group, keys) in asked {
        if group == "version" {
            continue;
        }
        let known = |key: &String| fields.iter().any(|f| f.group == group && f.key == *key);
        let keys = keys
            .as_object()
            .ok_or(format!("{group}: an object is expected"))?;
        if let Some(key) = keys.keys().find(|key| !known(key)) {
            return Err(format!("{group}.{key}: there is no such setting"));
        }
    }
    let mut commands = Vec::new();
    for field in fields {
        let name = format!("{}.{}", field.group, field.key);
        let value = asked
            .get(field.group)
            .and_then(|group| group.get(&field.key));
        let value = value.ok_or(format!("{name}: it is missing"))?;
        let command = (field.set)(value).filter(|_| allowed(&field.may, value));
        let command = command.ok_or(format!("{name}: {value} is not possible"))?;
        // 1 and 1.0 are the same number.
        let same = match (field.value.as_f64(), value.as_f64()) {
            (Some(old), Some(new)) => old == new,
            _ => field.value == *value,
        };
        if !same {
            commands.push(command);
        }
    }
    Ok(commands)
}

fn schema(fields: &[Field]) -> Value {
    let mut groups = Map::new();
    for (group, title) in [
        ("source", "Which source is heard"),
        ("trim_db", "Trims"),
        ("late_ms", "When the sources arrive"),
        ("plugins", "Plug-ins"),
    ] {
        let of_it = fields.iter().filter(|field| field.group == group);
        let properties: Map<String, Value> = of_it
            .map(|field| {
                let mut may = field.may.clone();
                if let Some(may) = may.as_object_mut() {
                    may.insert("title".into(), json!(field.title));
                }
                (field.key.clone(), may)
            })
            .collect();
        if !properties.is_empty() {
            let object = json!({
                "type": "object",
                "title": title,
                "properties": properties,
                "additionalProperties": false,
            });
            groups.insert(group.into(), object);
        }
    }
    let version = json!({ "type": "integer", "const": SHAPE, "readOnly": true });
    groups.insert("version".into(), version);
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "smixer",
        "type": "object",
        "properties": groups,
        "additionalProperties": false,
    })
}

fn fields_of(told: &Told) -> Vec<Field> {
    match (&told.desk, &told.state, &told.status) {
        (Some(desk), Some(state), Some(status)) => fields(desk, state, status),
        _ => Vec::new(),
    }
}

fn status_of(told: &Told, now: Instant) -> Map<String, Value> {
    let mut map = Map::new();
    let mut put = |key: &str, value| map.insert(key.into(), value);
    put("page_version", json!(told.server.version));
    let (Some(engine), Some(status)) = (&told.server.engine, &told.status) else {
        put("health", json!("bad"));
        put("problems", json!(["the engine does not run"]));
        put("state", json!("on"));
        return map;
    };
    put("health", json!(status.health));
    put("problems", json!(status.problems));
    put("state", json!(if status.power { "on" } else { "off" }));
    put("engine_version", json!(engine.version));
    put("uptime_s", json!(status.uptime_s));
    if let Some(desk) = &told.desk {
        put("total_ms", json!(desk.total_ms));
    }
    if let Some(dante) = &status.dante {
        put("dante_device", json!(dante.name));
    }
    // Without it nobody knows.
    if let Some(heard) = told.heard(now) {
        put("heard", json!(heard));
    }
    map
}

/// Adds a problem that is not the engine's: the sound is as good as before.
fn add(status: &mut Map<String, Value>, problem: String) {
    if let Some(problems) = status.get_mut("problems").and_then(Value::as_array_mut) {
        problems.push(problem.into());
    }
    if status.get("health") == Some(&json!(Health::Ok)) {
        status.insert("health".into(), json!(Health::Warn));
    }
}

/// What goes on in the hall, what a rider wants now that knows it, and what HOLD
/// does of that.
fn hall_of(hall: &Hall, now: Instant, would: Would) -> Value {
    let tenth = |db: f64| (db * 10.0).round() / 10.0;
    let said = hall.at(now);
    json!({
        "kind": said.map(|said| said.kind),
        "why_unknown": hall.fault.as_ref().filter(|_| said.is_none()),
        "rider_db": tenth(would.gain_db),
        "hold_db": would.lead_db.map(tenth),
        "off_db": would.view.off_db,
    })
}

impl Rig {
    fn ask(&self, by: &str, command: Command) -> Result<(), String> {
        self.runtime.block_on(self.engine.ask(by, command))
    }
}

impl Service for Rig {
    fn status(&self) -> Map<String, Value> {
        let now = Instant::now();
        let mut status = status_of(&self.engine.told(), now);
        let https = self.https.borrow().clone();
        let trouble = https.and_then(|https| https::trouble(&https, SystemTime::now()));
        if let Some(trouble) = trouble {
            add(&mut status, trouble);
        }
        if let Some(hall) = &self.hall {
            let told = hall_of(&hall.borrow(), now, *self.would.borrow());
            status.insert("hall".into(), told);
        }
        status
    }

    fn config(&self) -> Value {
        config(&fields_of(&self.engine.told()))
    }

    fn apply_config(&self, asked: Value, caller: &str) -> Result<Value, String> {
        let told = self.engine.told();
        if told.status.is_none() {
            return Err("the engine does not run".into());
        }
        for command in changes(&fields_of(&told), &asked)? {
            self.ask(caller, command)?;
        }
        // The engine tells the new state before it answers, the chains once a
        // second: what was asked for them is what is there.
        let mut now = self.config();
        if let (Some(now), Some(asked)) = (now.as_object_mut(), asked.get("plugins")) {
            now.insert("plugins".into(), asked.clone());
        }
        Ok(now)
    }

    fn schema(&self) -> Value {
        schema(&fields_of(&self.engine.told()))
    }

    fn sources(&self) -> Value {
        // The lists are in the schema: they belong to the site file.
        json!({ "errors": [] })
    }

    fn switchable(&self) -> bool {
        true
    }

    fn set_state(&self, on: bool, caller: &str) -> Result<(), String> {
        self.ask(caller, Command::Power { on })?;
        for _ in 0..SWITCHING {
            let status = self.engine.told().status.unwrap_or_default();
            if status.power == on && status.dante.is_some() == on {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{
        ChainStatus, DanteStatus, DeviceState, EngineView, Health, ServerView, SourceState,
        SourceView, StripState, StripView, SubmasterState,
    };

    /// Two strips; the first has two sources, a changed trim and plug-ins.
    fn told() -> Told {
        let source = |id: &str| SourceView {
            id: id.into(),
            name: id.to_uppercase(),
            trim_db: 1.5,
            late_ms: 20.0,
            ..SourceView::default()
        };
        let strip = |id: &str, sources: &[&str]| StripView {
            id: id.into(),
            name: id.to_uppercase(),
            sources: sources.iter().map(|id| source(id)).collect(),
            submaster: "all".into(),
            ..StripView::default()
        };
        let set = |source: &str| StripState {
            auto: false,
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: source.into(),
            sources: Default::default(),
            point_lufs: None,
        };
        let mut voice = set("cable");
        let changed = SourceState {
            trim_db: Some(-2.0),
            late_ms: None,
        };
        voice.sources.insert("radio".into(), changed);
        let mut state = State::default();
        state.strips.insert("voice".into(), voice);
        state.strips.insert("band".into(), set("band"));
        let all = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        state.submasters.insert("all".into(), all);
        let chain = |state| ChainStatus {
            insert: InsertId {
                at: Place::Strip("voice".into()),
                nth: 1,
            },
            state,
            latency_ms: 0.0,
            problem: None,
            restarts: 0,
            missed: 0,
            dry: 0,
            window: None,
            plugins: Vec::new(),
        };
        Told {
            server: ServerView {
                version: "2.0.0".into(),
                engine: Some(EngineView {
                    version: "1.0.0".into(),
                    run: "x".into(),
                }),
                ..ServerView::default()
            },
            desk: Some(Desk {
                total_ms: 500.0,
                strips: vec![
                    strip("voice", &["cable", "radio"]),
                    strip("band", &["band"]),
                ],
                ..Desk::default()
            }),
            state: Some(state),
            status: Some(Status {
                power: true,
                health: Health::Warn,
                problems: vec!["a problem".into()],
                uptime_s: 5,
                dante: Some(DanteStatus {
                    name: "smixer".into(),
                    state: DeviceState::Running,
                    clock: true,
                    ..DanteStatus::default()
                }),
                chains: vec![chain(ChainState::Running), {
                    let mut failed = chain(ChainState::Failed);
                    failed.insert.nth = 2;
                    failed
                }],
                ..Status::default()
            }),
            ..Told::default()
        }
    }

    fn now() -> Value {
        json!({
            "version": 1,
            "source": { "voice": "cable" },
            "trim_db": { "voice/cable": 1.5, "voice/radio": -2.0, "band/band": 1.5 },
            "late_ms": { "voice/cable": 20.0, "voice/radio": 20.0, "band/band": 20.0 },
            "plugins": { "strip:voice:1": true, "strip:voice:2": true },
        })
    }

    #[test]
    fn the_status_says_how_the_engine_is() {
        let status_of = |told: &Told| status_of(told, Instant::now());
        assert_eq!(
            Value::Object(status_of(&told())),
            json!({
                "page_version": "2.0.0", "engine_version": "1.0.0", "health": "warn",
                "problems": ["a problem"], "state": "on", "uptime_s": 5, "total_ms": 500.0,
                "dante_device": "smixer", "heard": ["voice", "band"],
            })
        );
        let mut starts = told();
        starts.status.as_mut().unwrap().dante = None;
        assert!(!status_of(&starts).contains_key("heard"));
        let mut off = told();
        off.status.as_mut().unwrap().power = false;
        assert_eq!(status_of(&off)["state"], "off");
        let status = status_of(&Told::default());
        assert_eq!(status["health"], "bad");
        assert_eq!(status["problems"], json!(["the engine does not run"]));
    }

    #[test]
    fn the_config_is_what_is_set_now_and_the_schema_knows_all_of_it() {
        let fields = fields_of(&told());
        assert_eq!(config(&fields), now());
        assert_eq!(
            config(&fields_of(&Told::default())),
            json!({ "version": 1 })
        );
        let schema = schema(&fields);
        let properties = &schema["properties"];
        for (group, keys) in now().as_object().unwrap() {
            for key in keys.as_object().into_iter().flat_map(Map::keys) {
                let title = &properties[group]["properties"][key]["title"];
                assert!(title.is_string(), "{group}.{key}");
            }
        }
        let of_voice = &properties["source"]["properties"]["voice"];
        assert_eq!(of_voice["enum"], json!(["cable", "radio"]));
        let trim = &properties["trim_db"]["properties"]["voice/radio"];
        assert_eq!(trim["title"], "VOICE (RADIO): trim");
        assert_eq!(
            (&trim["minimum"], &trim["maximum"]),
            (&json!(-60.0), &json!(40.0))
        );
    }

    #[test]
    fn only_what_is_different_is_done() {
        let fields = fields_of(&told());
        assert_eq!(changes(&fields, &now()), Ok(vec![]));
        let mut asked = now();
        asked["source"]["voice"] = json!("radio");
        asked["trim_db"]["voice/radio"] = json!(3);
        asked["late_ms"]["band/band"] = json!(-8.5);
        asked["plugins"]["strip:voice:1"] = json!(false);
        assert_eq!(
            changes(&fields, &asked).unwrap(),
            [
                Command::Choose {
                    strip: "voice".into(),
                    source: "radio".into()
                },
                Command::Trim {
                    strip: "voice".into(),
                    source: "radio".into(),
                    db: 3.0
                },
                Command::Late {
                    strip: "band".into(),
                    source: "band".into(),
                    ms: -8.5
                },
                Command::Plugins {
                    insert: InsertId {
                        at: Place::Strip("voice".into()),
                        nth: 1
                    },
                    on: false
                },
            ]
        );
        // The same number in another writing is no change.
        let mut same = now();
        same["late_ms"]["band/band"] = json!(20);
        assert_eq!(changes(&fields, &same), Ok(vec![]));
    }

    #[test]
    fn what_cannot_be_is_refused_by_name() {
        let fields = fields_of(&told());
        let refused = |change: fn(&mut Value)| {
            let mut asked = now();
            change(&mut asked);
            changes(&fields, &asked).unwrap_err()
        };
        for (change, said) in [
            (
                (|c| c["version"] = json!(2)) as fn(&mut Value),
                "version: 1 is expected",
            ),
            (
                |c| c["source"]["voice"] = json!("wire"),
                "source.voice: \"wire\" is not possible",
            ),
            (
                |c| c["trim_db"]["voice/cable"] = json!(40.5),
                "trim_db.voice/cable: 40.5 is not possible",
            ),
            (
                |c| c["late_ms"]["voice/cable"] = json!(-1000.5),
                "late_ms.voice/cable: -1000.5 is not possible",
            ),
            (
                |c| c["plugins"]["strip:voice:1"] = json!("on"),
                "plugins.strip:voice:1: \"on\" is not possible",
            ),
            (
                |c| c["source"]["choir"] = json!("x"),
                "source.choir: there is no such setting",
            ),
            (|c| c["mute"] = json!(true), "mute: an object is expected"),
            (
                |c| c["late_ms"] = json!({}),
                "late_ms.voice/cable: it is missing",
            ),
        ] {
            assert_eq!(refused(change), said);
        }
        assert!(changes(&fields, &json!([])).is_err());
    }

    #[test]
    fn a_chain_is_named_by_its_place() {
        let at = |at| key(&InsertId { at, nth: 0 });
        let source = Place::Source {
            strip: "a".into(),
            source: "b".into(),
        };
        assert_eq!(at(source), "source:a/b:0");
        assert_eq!(at(Place::Submaster("a".into())), "submaster:a:0");
    }
}
