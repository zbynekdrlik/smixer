//! What fohmixer's hub asks for: Live's control script knows these commands,
//! and answers them with these words.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::moment::{Change, Moment, Written, change};
use super::set::{Failure, Id, Property, Set, reference};
use crate::engine::Engine;
use crate::lock;

/// Who moves a fader, in the engine's log.
const WHO: &str = "fohmixer";

/// What a connection listens to, by its key.
pub(super) type Listeners = BTreeMap<String, Listener>;

pub(super) struct Listener {
    property: Property,
    /// Whether Live's text goes with the value.
    with_text: bool,
    last: (Value, Option<String>),
}

/// Where a command is carried out.
pub(super) struct Desk<'a> {
    pub engine: &'a Engine,
    pub set: &'a Set,
    pub written: &'a Mutex<Written>,
    pub listeners: &'a Mutex<Listeners>,
}

fn failed(kind: &'static str, detail: impl Into<String>) -> Failure {
    Failure::new("OpError", kind, detail)
}

/// A property as fohmixer writes about it: the object, and its name.
type Found<'a> = (Option<Id>, &'a str);

/// The arguments of a command: those it needs, and those it may have.
struct Arguments<'a> {
    of: &'a str,
    given: &'a Map<String, Value>,
}

impl<'a> Arguments<'a> {
    fn check(&self, needed: &[&str], possible: &[&str]) -> Result<(), Failure> {
        for name in needed {
            if !self.given.contains_key(*name) {
                return Err(failed("bad args", format!("{} needs {name}", self.of)));
            }
        }
        let known = |name: &&str| needed.contains(name) || possible.contains(name);
        let names = self.given.keys().map(String::as_str);
        let unknown: Vec<_> = names.filter(|name| !known(name)).collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let detail = format!("{} does not take {}", self.of, unknown.join(", "));
        Err(failed("bad args", detail))
    }

    fn property(&self) -> Result<&'a str, Failure> {
        match self.given.get("prop") {
            Some(Value::String(name)) if name.starts_with('_') => {
                Err(failed("forbidden", name.clone()))
            }
            Some(Value::String(name)) if !name.is_empty() => Ok(name),
            _ => Err(failed("bad args", "prop must be a non-empty string")),
        }
    }

    fn with_text(&self) -> bool {
        self.given.get("display").and_then(Value::as_bool) == Some(true)
    }
}

impl Desk<'_> {
    /// Waits as long as the engine hangs. Live answers nothing either then, and
    /// the hub gives up by itself: what the engine said before may no longer be
    /// so, and camera-box would take it for a proof.
    async fn awake(&self) {
        let told = || Moment::of(self.engine.told());
        while told().is_some_and(|(_, moment)| moment.hangs()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Carries out one command. The answer is what the script puts in its
    /// place in the result.
    pub async fn answer(&self, command: &Value) -> Value {
        self.awake().await;
        match self.carry_out(command).await {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err(failure) => json!({
                "ok": false,
                "error": failure.to_string(),
                "errorType": failure.class,
            }),
        }
    }

    async fn carry_out(&self, command: &Value) -> Result<Value, Failure> {
        let malformed = |why: &str| failed("malformed command", why);
        let command = command
            .as_object()
            .ok_or_else(|| malformed("a command must be an object"))?;
        let name = match command.get("name") {
            Some(Value::String(name)) if name.starts_with('_') => {
                return Err(failed("forbidden", name.clone()));
            }
            Some(Value::String(name)) if !name.is_empty() => name.as_str(),
            _ => return Err(malformed("name must be a non-empty string")),
        };
        let target = command.get("target");
        let target = target.ok_or_else(|| malformed("target is missing"))?;
        let object = self.set.find(target)?;
        if ![
            "get_prop",
            "set_prop",
            "add_listener",
            "remove_listener",
            "describe",
        ]
        .contains(&name)
        {
            return Err(failed("no such function", name));
        }
        let none = Map::new();
        let given = match command.get("args") {
            None | Some(Value::Null) => &none,
            Some(Value::Object(given)) => given,
            Some(_) => return Err(failed("bad args", format!("{name} takes an object"))),
        };
        let arguments = Arguments { of: name, given };
        match name {
            "get_prop" => {
                arguments.check(&["prop"], &["display"])?;
                self.get((object, arguments.property()?), arguments.with_text())
            }
            "set_prop" => {
                arguments.check(&["prop", "value"], &[])?;
                let value = given.get("value").unwrap_or(&Value::Null);
                self.set((object, arguments.property()?), value).await
            }
            "add_listener" => {
                arguments.check(&["prop"], &["display"])?;
                self.listen((object, arguments.property()?), arguments.with_text())
            }
            "remove_listener" => {
                arguments.check(&["prop"], &[])?;
                self.forget((object, arguments.property()?))
            }
            _ => {
                arguments.check(&[], &[])?;
                Ok(self.describe(object))
            }
        }
    }

    fn moment(&self) -> Result<Moment, Failure> {
        let moment = Moment::of(self.engine.told()).map(|(_, moment)| moment);
        moment.ok_or_else(|| Failure::new("RuntimeError", "live error", "the mixer does not play"))
    }

    fn property(&self, (object, name): Found<'_>) -> Option<&Property> {
        self.set.object(object?)?.property(name)
    }

    fn get(&self, found: Found<'_>, with_text: bool) -> Result<Value, Failure> {
        let missing = || failed("no such property", found.1);
        let property = self.property(found).ok_or_else(missing)?;
        let moment = self.moment()?;
        let value = moment.read(self.set, &lock(self.written), &property.is);
        if !with_text {
            return Ok(value);
        }
        Ok(json!({ "value": value, "display": moment.text(&property.is) }))
    }

    async fn set(&self, found: Found<'_>, value: &Value) -> Result<Value, Failure> {
        let missing = || failed("no such property", found.1);
        let property = self.property(found).ok_or_else(missing)?;
        let Change { command, volume } = change(property.name, &property.is, value)?;
        if let Some((fader, volume, db)) = volume {
            // Before the engine tells what came of it.
            lock(self.written).remember(fader, volume, db);
        }
        let refused = |why| Failure::new("RuntimeError", "live error", why);
        self.engine.ask(WHO, command).await.map_err(refused)?;
        Ok(Value::Null)
    }

    fn listen(&self, found: Found<'_>, with_text: bool) -> Result<Value, Failure> {
        let property = self.property(found).filter(|property| property.tells);
        let property = property.ok_or_else(|| failed("not observable", found.1))?;
        let moment = self.moment()?;
        let key = key(found);
        let mut listeners = lock(self.listeners);
        // Whoever asked for the text once gets it from then on.
        let with_text = with_text || listeners.get(&key).is_some_and(|is| is.with_text);
        let last = say(self.set, &moment, &lock(self.written), property, with_text);
        let item = item(&key, &last);
        let listener = Listener {
            property: property.clone(),
            with_text,
            last,
        };
        listeners.insert(key, listener);
        Ok(item)
    }

    fn forget(&self, found: Found<'_>) -> Result<Value, Failure> {
        let key = key(found);
        match lock(self.listeners).remove(&key) {
            Some(_) => Ok(Value::Null),
            None => Err(failed("not subscribed", key)),
        }
    }

    fn describe(&self, object: Option<Id>) -> Value {
        let object = object.and_then(|id| self.set.object(id));
        let properties = object.map_or(&[][..], |object| &object.properties);
        let names = |only_telling: bool| {
            let names = properties.iter().filter(|p| p.tells || !only_telling);
            let mut names: Vec<_> = names.map(|property| property.name).collect();
            names.sort_unstable();
            names
        };
        json!({
            "class": object.map_or("NoneType", |object| object.class),
            "observable": names(true),
            "properties": names(false),
            "functions": [],
        })
    }
}

fn key((object, name): Found<'_>) -> String {
    format!("{}.{name}", object.map(reference).unwrap_or_default())
}

fn say(
    set: &Set,
    moment: &Moment,
    written: &Written,
    property: &Property,
    with_text: bool,
) -> (Value, Option<String>) {
    let text = if with_text {
        moment.text(&property.is)
    } else {
        None
    };
    (moment.read(set, written, &property.is), text)
}

fn item(key: &str, (value, text): &(Value, Option<String>)) -> Value {
    let mut item = json!({ "key": key, "value": value });
    if let Some(text) = text {
        item["display"] = text.as_str().into();
    }
    item
}

/// What is new for whoever listens: each thing once, as it is now.
pub(super) fn news(
    set: &Set,
    moment: &Moment,
    written: &Mutex<Written>,
    listeners: &Mutex<Listeners>,
) -> Vec<Value> {
    let mut listeners = lock(listeners);
    let written = lock(written);
    let mut news = Vec::new();
    for (key, listener) in listeners.iter_mut() {
        let now = say(
            set,
            moment,
            &written,
            &listener.property,
            listener.with_text,
        );
        if now != listener.last {
            news.push(item(key, &now));
            listener.last = now;
        }
    }
    news
}
