//! The set for a desk of the engine and the names of the site file.

use std::collections::HashSet;

use fohmixer_proto::markers::{self, TUNER_CLASS};
use fohmixer_proto::stream_proof::{BUS, GROUP, HAND1_SYNC, NO_INPUT, STREAM_TRACK};
use serde_json::Value;
use sx_proto::{Desk, Fader};

use super::set::{Id, Is, Meter, NAME, Object, Output, Property, SONG, Set, Side, Sound};
use super::site::{RESERVED, Section};

/// The device that tells a track's loudness, as fohmixer's hub looks for it.
const LOUDNESS: (&str, &str) = ("FohMixer LUFS", "MxDeviceAudioEffect");
/// The marker by which fohmixer finds the stream's loudness.
const STREAM_MARKER: &str = "+CTRL:stream";

fn says(name: &'static str, is: Is) -> Property {
    Property {
        name,
        is,
        tells: false,
    }
}

fn tells(name: &'static str, is: Is) -> Property {
    Property {
        name,
        is,
        tells: true,
    }
}

fn fixed(value: impl Into<Value>) -> Is {
    Is::Fixed(value.into())
}

/// A track before it is an object.
struct Plan<'a> {
    name: String,
    sound: Sound,
    fader: Option<Fader>,
    /// The place of the group it is in.
    group: Option<usize>,
    foldable: bool,
    marker: Option<&'a str>,
}

/// What the tracks are called.
struct Names<'a> {
    section: &'a Section,
    taken: HashSet<String>,
}

impl<'a> Names<'a> {
    fn new(section: &'a Section) -> Self {
        let given = section.tracks.iter().map(|track| track.name.as_str());
        let taken = RESERVED.into_iter().chain([HAND1_SYNC]).chain(given);
        Self {
            section,
            taken: taken.map(Into::into).collect(),
        }
    }

    /// The name and the marker of the fader that the engine calls `name`. One
    /// that the site file does not have gets a name nobody else has: fohmixer
    /// finds a track by its name, and only by its name does the proof of what
    /// the stream gets know the first hand.
    fn of(&mut self, fader: &Fader, name: &str) -> (String, Option<&'a str>) {
        let known = self.section.tracks.iter().find(|track| track.of == *fader);
        if let Some(track) = known {
            return (track.name.clone(), track.marker.as_deref());
        }
        let (Fader::Strip(id) | Fader::Submaster(id)) = fader;
        let mut free = name.to_owned();
        while self.taken.contains(&free) {
            free = format!("{free} ({id})");
        }
        self.taken.insert(free.clone());
        (free, None)
    }
}

/// The tracks in their order: each submaster, then its strips.
fn plan<'a>(desk: &Desk, section: &'a Section) -> Vec<Plan<'a>> {
    let own = |name: &str, foldable, marker| Plan {
        name: name.into(),
        sound: Sound::Stream,
        fader: None,
        group: None,
        foldable,
        marker,
    };
    let mut names = Names::new(section);
    let mut track = |fader: Fader, name: &str, sound, group| {
        let (name, marker) = names.of(&fader, name);
        Plan {
            name,
            sound,
            foldable: matches!(fader, Fader::Submaster(_)),
            fader: Some(fader),
            group: Some(group),
            marker,
        }
    };
    let mut tracks = vec![own(BUS, true, None)];
    let mut strips: Vec<_> = desk.strips.iter().enumerate().collect();
    for (place, submaster) in desk.submasters.iter().enumerate() {
        let group = tracks.len();
        let fader = Fader::Submaster(submaster.id.clone());
        tracks.push(track(fader, &submaster.name, Sound::Submaster(place), 0));
        for (place, strip) in strips.extract_if(.., |(_, strip)| strip.submaster == submaster.id) {
            let fader = Fader::Strip(strip.id.clone());
            tracks.push(track(fader, &strip.name, Sound::Strip(place), group));
        }
    }
    // Those of a submaster nobody told of. For all anybody knows the stream
    // gets them, and the proof has to say so.
    for (place, strip) in strips {
        let fader = Fader::Strip(strip.id.clone());
        tracks.push(track(fader, &strip.name, Sound::Strip(place), 0));
    }
    tracks.push(own(STREAM_TRACK, false, Some(STREAM_MARKER)));
    tracks
}

/// By what fohmixer's pages find each fader today: by the place of its track
/// and by the track's name.
pub(crate) fn names(desk: &Desk, section: &Section) -> Vec<(Fader, [String; 2])> {
    let tracks = plan(desk, section).into_iter().enumerate();
    let names = |place, name| [format!("tracks {place}"), format!("tracks[name={name}]")];
    tracks
        .filter_map(|(place, track)| Some((track.fader?, names(place, track.name))))
        .collect()
}

/// Where a track's sound goes: the kind of the output, and its channel.
fn output(track: &Plan<'_>) -> (Is, Is) {
    match (track.group, track.foldable) {
        (Some(_), _) => (fixed(GROUP), fixed("")),
        (None, true) => (fixed(STREAM_TRACK), fixed("")),
        (None, false) => (Is::Leaves(Output::Stream), Is::Channels(Output::Stream)),
    }
}

/// Objects below the tracks; their numbers begin at `from`.
struct Below {
    from: Id,
    objects: Vec<Object>,
}

impl Below {
    fn add(&mut self, class: &'static str, path: String, properties: Vec<Property>) -> Id {
        self.objects.push(Object {
            class,
            path,
            properties,
        });
        self.from + self.objects.len() - 1
    }

    /// Something that has nothing but the name it is shown by.
    fn shown(&mut self, class: &'static str, path: String, name: Is) -> Is {
        Is::Object(Some(self.add(
            class,
            path,
            vec![says("display_name", name)],
        )))
    }

    fn output(&mut self, track: &str, (kind, channel): (Is, Is)) -> [Property; 2] {
        let mut shown = |name, class, is| {
            let path = format!("{track} {name}");
            says(name, self.shown(class, path, is))
        };
        [
            shown("output_routing_type", "RoutingType", kind),
            shown("output_routing_channel", "RoutingChannel", channel),
        ]
    }

    /// The fader and the pan of a track.
    fn mixer(&mut self, track: &str, fader: Option<&Fader>) -> Id {
        let path = format!("{track} mixer_device");
        let strip = match fader {
            Some(Fader::Strip(id)) => Some(id.clone()),
            _ => None,
        };
        let mut parameter = |name, title: &str, value, (least, usual): (f64, f64)| {
            let properties = vec![
                tells("name", fixed(title)),
                tells("value", value),
                says("min", fixed(least)),
                says("max", fixed(1.0)),
                says("default_value", fixed(usual)),
            ];
            let id = self.add("DeviceParameter", format!("{path} {name}"), properties);
            says(name, Is::Object(Some(id)))
        };
        let unity = fohmixer_proto::volume::UNITY;
        let volume = Is::Volume(fader.cloned());
        let properties = vec![
            parameter("volume", "Track Volume", volume, (0.0, unity)),
            parameter("panning", "Track Panning", Is::Pan(strip), (-1.0, 0.0)),
            tells("sends", Is::Objects(Vec::new())),
        ];
        self.add("MixerDevice", path, properties)
    }

    /// A device that is there for fohmixer to find.
    fn device(&mut self, track: &str, nth: usize, name: &str, class: &str) -> Id {
        let properties = vec![
            tells("name", fixed(name)),
            says("class_name", fixed(class)),
            says("class_display_name", fixed(name)),
            says("can_have_chains", fixed(false)),
            tells("parameters", Is::Objects(Vec::new())),
        ];
        self.add("Device", format!("{track} devices {nth}"), properties)
    }
}

impl Set {
    pub fn new(desk: &Desk, section: &Section) -> Self {
        let plan = plan(desk, section);
        let first = SONG + 1;
        let main = first + plan.len();
        let mut below = Below {
            from: main + 2,
            objects: Vec::new(),
        };
        let mut meters = Vec::new();
        let mut objects = vec![song(first..main, main)];
        for (place, planned) in plan.iter().enumerate() {
            objects.push(track(planned, (first, place), &mut below, &mut meters));
        }
        objects.push(main_track(&mut below));
        objects.push(Object {
            class: "Application",
            path: "live_app".into(),
            properties: Vec::new(),
        });
        objects.append(&mut below.objects);
        let there = |fader: &Fader| plan.iter().any(|track| track.fader.as_ref() == Some(fader));
        let missing = section.tracks.iter().filter(|track| !there(&track.of));
        Self {
            objects,
            meters,
            missing: missing.map(|track| track.name.clone()).collect(),
        }
    }
}

/// The devices fohmixer looks for on a track: its marker, and what tells its
/// loudness if the marker asks for that.
fn devices(track: &Plan<'_>, path: &str, below: &mut Below, meters: &mut Vec<Meter>) -> Vec<Id> {
    let Some(marker) = track.marker else {
        return Vec::new();
    };
    let mut devices = vec![below.device(path, 0, marker, TUNER_CLASS)];
    let read = markers::parse(marker);
    if read.lufs.is_some() || !read.ctrls.is_empty() {
        let (name, class) = LOUDNESS;
        let device = below.device(path, 1, name, class);
        devices.push(device);
        meters.push(Meter {
            device,
            track: track.name.clone(),
            sound: track.sound,
        });
    }
    devices
}

/// The track at `place`; the first one is the object `first`.
fn track(
    track: &Plan<'_>,
    (first, place): (Id, usize),
    below: &mut Below,
    meters: &mut Vec<Meter>,
) -> Object {
    let path = format!("live_set tracks {place}");
    let devices = devices(track, &path, below, meters);
    let mute = track.fader.clone().map_or(fixed(false), Is::Mute);
    let level = |side| Is::Level {
        sound: track.sound,
        side,
        fader: track.fader.clone(),
    };
    let group = track.group.map(|group| first + group);
    let mixer = below.mixer(&path, track.fader.as_ref());
    let from_inside = track.foldable || track.fader.is_none();
    let input = fixed(if from_inside { NO_INPUT } else { "Ext. In" });
    let input = below.shown("RoutingType", format!("{path} input_routing_type"), input);
    let mut properties = vec![
        tells("name", fixed(track.name.as_str())),
        tells("mute", mute),
        tells("arm", fixed(false)),
        tells("output_meter_left", level(Side::Left)),
        tells("output_meter_right", level(Side::Right)),
        tells("output_meter_level", level(Side::Higher)),
        tells("devices", Is::Objects(devices)),
        says("is_foldable", fixed(track.foldable)),
        says("fold_state", fixed(0)),
        says("group_track", Is::Object(group)),
        says("mixer_device", Is::Object(Some(mixer))),
        says("input_routing_type", input),
    ];
    properties.extend(below.output(&path, output(track)));
    Object {
        class: "Track",
        path,
        properties,
    }
}

/// Nothing of the stream goes over the main track: it is what the headphones
/// hear.
fn main_track(below: &mut Below) -> Object {
    let path = "live_set master_track".to_owned();
    let headphones = Output::Headphones;
    let mut properties = vec![
        tells("name", fixed("Main")),
        tells("devices", Is::Objects(Vec::new())),
    ];
    properties.extend(below.output(&path, (Is::Leaves(headphones), Is::Channels(headphones))));
    Object {
        class: "Track",
        path,
        properties,
    }
}

fn song(tracks: std::ops::Range<Id>, main: Id) -> Object {
    let tracks = || Is::Objects(tracks.clone().collect());
    let none = || Is::Objects(Vec::new());
    Object {
        class: "Song",
        path: "live_set".into(),
        properties: vec![
            says("name", fixed(NAME)),
            tells("is_playing", fixed(false)),
            tells("tracks", tracks()),
            tells("visible_tracks", tracks()),
            tells("return_tracks", none()),
            tells("cue_points", none()),
            says("master_track", Is::Object(Some(main))),
        ],
    }
}
