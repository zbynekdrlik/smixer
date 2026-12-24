//! What fohmixer sees of the mixer: a Live set with a track for every fader.
//!
//! ```text
//! the bus                 a group; what it sums up is the stream
//!   a submaster           a group in it
//!     a strip             a track in that
//! the stream's own track  gets the bus, and goes to the outputs
//! ```
//!
//! Every strip and submaster of the engine's desk is a track, also those the
//! site file gives no name: whoever asks which tracks reach the stream gets
//! all of them.

use std::fmt;

use fohmixer_proto::path::{LomPath, PathError, Step, steps_text};
use serde_json::{Value, json};
use sx_proto::Fader;

/// The set's name. fohmixer shows it, and knows the loudness by it.
pub(super) const NAME: &str = "smixer";
/// The song, the first object; the tracks follow it.
pub(super) const SONG: Id = 0;

/// An object of the set, by its place in [`Set::objects`].
pub(super) type Id = usize;

/// A sound with a level and a loudness. The numbers are places in
/// [`sx_proto::Values`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sound {
    Strip(usize),
    Submaster(usize),
    Stream,
}

/// What a level shows of the left and the right side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
    Higher,
}

/// Where a sound leaves the mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Output {
    Stream,
    Headphones,
}

/// What a property is. All but the fixed ones are read from the engine
/// whenever somebody asks.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Is {
    Fixed(Value),
    Object(Option<Id>),
    Objects(Vec<Id>),
    /// A fader; without one the sound passes as it is.
    Volume(Option<Fader>),
    /// The pan of a strip; a submaster has none.
    Pan(Option<String>),
    Mute(Fader),
    /// The level after the fader, or what it would be if it were not muted.
    Level {
        sound: Sound,
        side: Side,
        fader: Option<Fader>,
    },
    /// What kind of output it is.
    Leaves(Output),
    /// Its channels.
    Channels(Output),
}

impl Is {
    /// Whether it can say something else later.
    pub fn moves(&self) -> bool {
        !matches!(self, Self::Fixed(_) | Self::Object(_) | Self::Objects(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Property {
    pub name: &'static str,
    pub is: Is,
    /// Whether it can be listened to.
    pub tells: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Object {
    /// The class it has in Live.
    pub class: &'static str,
    /// The way to it from the set, with numbers for names.
    pub path: String,
    pub properties: Vec<Property>,
}

impl Object {
    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }

    fn name(&self) -> Option<&str> {
        match self.property("name").map(|name| &name.is) {
            Some(Is::Fixed(Value::String(name))) => Some(name),
            _ => None,
        }
    }
}

/// A track with a loudness that is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Meter {
    pub device: Id,
    pub track: String,
    pub sound: Sound,
}

/// Why something cannot be done, in the words of Live's control script: the
/// hub acts on some of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub kind: &'static str,
    pub detail: String,
    /// The script's name for the kind of failure.
    pub class: &'static str,
}

impl Failure {
    pub fn new(class: &'static str, kind: &'static str, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            class,
        }
    }

    fn path(kind: &'static str, detail: impl Into<String>) -> Self {
        Self::new("PathError", kind, detail)
    }
}

impl From<PathError> for Failure {
    fn from(error: PathError) -> Self {
        Self::path(error.kind, error.detail)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.detail.as_str() {
            "" => f.write_str(self.kind),
            detail => write!(f, "{}: {detail}", self.kind),
        }
    }
}

/// The set. It stays as it is as long as the engine's desk does; only what its
/// properties say changes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Set {
    pub objects: Vec<Object>,
    pub meters: Vec<Meter>,
    /// Tracks of the site file whose strip or submaster the engine does not
    /// have.
    pub missing: Vec<String>,
}

impl Set {
    pub fn object(&self, id: Id) -> Option<&Object> {
        self.objects.get(id)
    }

    /// An object as the script tells it.
    pub fn tell(&self, id: Id) -> Value {
        let Some(object) = self.object(id) else {
            return Value::Null;
        };
        let mut told = json!({
            "$ref": reference(id),
            "path": object.path,
            "class": object.class,
        });
        if let Some(name) = object.name() {
            told["name"] = name.into();
        }
        told
    }

    /// The object a command is for; none for something that is no object, as
    /// the group of a track that is in none.
    pub fn find(&self, target: &Value) -> Result<Option<Id>, Failure> {
        if let Some(reference) = target.get("$ref") {
            return self.by_reference(reference, target.get("class")).map(Some);
        }
        match target.get("path").unwrap_or(target) {
            Value::String(path) => self.by_path(path),
            other => Err(Failure::path("bad target", other.to_string())),
        }
    }

    fn by_reference(&self, reference: &Value, class: Option<&Value>) -> Result<Id, Failure> {
        let unknown = |kind, detail| Failure::new("UnknownRef", kind, detail);
        let Value::String(text) = reference else {
            return Err(unknown("bad id", reference.to_string()));
        };
        let number = text.strip_prefix(REFERENCE).and_then(|n| n.parse().ok());
        let found = number.and_then(|id| Some((id, self.object(id)?)));
        let (id, object) = found.ok_or_else(|| unknown("unknown id", text.clone()))?;
        match class {
            Some(class) if *class != object.class => {
                let class = class.as_str().map_or_else(|| class.to_string(), Into::into);
                let detail = format!("{text} is {}, not {class}", object.class);
                Err(Failure::new("StaleRef", "class changed", detail))
            }
            _ => Ok(id),
        }
    }

    fn by_path(&self, path: &str) -> Result<Option<Id>, Failure> {
        let path = LomPath::parse(path)?;
        let is_root = |object: &Object| object.path == path.root;
        let mut at = if path.root == "live_set" {
            Some(SONG)
        } else {
            self.objects.iter().position(is_root)
        };
        for step in &path.steps {
            at = self.step(at, step)?;
        }
        Ok(at)
    }

    fn step(&self, from: Option<Id>, step: &Step) -> Result<Option<Id>, Failure> {
        let text = || steps_text(std::slice::from_ref(step));
        let not_found = || Failure::path("not found", text());
        let property = from
            .and_then(|id| self.object(id))
            .and_then(|object| object.property(&step.attr))
            .ok_or_else(not_found)?;
        let list: &[Id] = match &property.is {
            Is::Objects(list) => list,
            _ => &[],
        };
        if let Some(index) = step.index {
            let found = usize::try_from(index).ok().and_then(|at| list.get(at));
            return found.copied().map(Some).ok_or_else(not_found);
        }
        let Some(name) = &step.name else {
            return Ok(match property.is {
                Is::Object(object) => object,
                _ => None,
            });
        };
        let named = |id: &&Id| self.object(**id).and_then(Object::name) == Some(name);
        let mut found = list.iter().filter(named);
        match (found.next(), found.next()) {
            (Some(id), None) => Ok(Some(*id)),
            (None, _) => Err(not_found()),
            (Some(_), Some(_)) => Err(Failure::path("ambiguous", text())),
        }
    }
}

const REFERENCE: &str = "live_";

/// What stands for an object in the messages. A connection sees one set only,
/// so it never means another one.
pub(super) fn reference(id: Id) -> String {
    format!("{REFERENCE}{id}")
}
