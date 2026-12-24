//! The set for a desk of the engine and the names of the site file.

use fohmixer_proto::markers::{self, TUNER_CLASS};
use fohmixer_proto::stream_proof::{BUS, GROUP, NO_INPUT, STREAM_TRACK};
use serde_json::Value;
use sx_proto::{Desk, Fader};

use super::set::{Id, Is, Meter, NAME, Object, Output, Property, SONG, Set, Side, Sound};
use super::site::Section;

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
    name: &'a str,
    sound: Sound,
    fader: Option<Fader>,
    /// The place of the group it is in.
    group: Option<usize>,
    foldable: bool,
    marker: Option<&'a str>,
}

/// The tracks in their order.
fn plan<'a>(desk: &'a Desk, section: &'a Section) -> Vec<Plan<'a>> {
    let bus = Plan {
        name: BUS,
        sound: Sound::Stream,
        fader: None,
        group: None,
        foldable: true,
        marker: None,
    };
    let known = |fader: Fader, name: &'a str| {
        let track = section.tracks.iter().find(|track| track.of == fader);
        let marker = track.and_then(|track| track.marker.as_deref());
        (Some(fader), track.map_or(name, |track| &track.name), marker)
    };
    let mut tracks = vec![bus];
    for (place, submaster) in desk.submasters.iter().enumerate() {
        let group = tracks.len();
        let (fader, name, marker) = known(Fader::Submaster(submaster.id.clone()), &submaster.name);
        tracks.push(Plan {
            name,
            sound: Sound::Submaster(place),
            fader,
            group: Some(0),
            foldable: true,
            marker,
        });
        let strips = desk.strips.iter().enumerate();
        for (place, strip) in strips.filter(|(_, strip)| strip.submaster == submaster.id) {
            let (fader, name, marker) = known(Fader::Strip(strip.id.clone()), &strip.name);
            tracks.push(Plan {
                name,
                sound: Sound::Strip(place),
                fader,
                group: Some(group),
                foldable: false,
                marker,
            });
        }
    }
    tracks.push(Plan {
        name: STREAM_TRACK,
        sound: Sound::Stream,
        fader: None,
        group: None,
        foldable: false,
        marker: Some(STREAM_MARKER),
    });
    tracks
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
        for (place, track) in plan.iter().enumerate() {
            let path = format!("live_set tracks {place}");
            let mut devices = Vec::new();
            if let Some(marker) = track.marker {
                devices.push(below.device(&path, 0, marker, TUNER_CLASS));
                let read = markers::parse(marker);
                if read.lufs.is_some() || !read.ctrls.is_empty() {
                    let (name, class) = LOUDNESS;
                    let device = below.device(&path, 1, name, class);
                    devices.push(device);
                    meters.push(Meter {
                        device,
                        track: track.name.to_owned(),
                        sound: track.sound,
                    });
                }
            }
            let mute = track.fader.clone().map_or(fixed(false), Is::Mute);
            let level = |side| Is::Level {
                sound: track.sound,
                side,
                fader: track.fader.clone(),
            };
            let from_inside = track.foldable || track.fader.is_none();
            let input = fixed(if from_inside { NO_INPUT } else { "Ext. In" });
            let input_path = format!("{path} input_routing_type");
            let mut properties = vec![
                tells("name", fixed(track.name)),
                tells("mute", mute),
                tells("arm", fixed(false)),
                tells("output_meter_left", level(Side::Left)),
                tells("output_meter_right", level(Side::Right)),
                tells("output_meter_level", level(Side::Higher)),
                tells("devices", Is::Objects(devices)),
                says("is_foldable", fixed(track.foldable)),
                says("fold_state", fixed(0)),
                says(
                    "group_track",
                    Is::Object(track.group.map(|group| first + group)),
                ),
                says(
                    "mixer_device",
                    Is::Object(Some(below.mixer(&path, track.fader.as_ref()))),
                ),
                says(
                    "input_routing_type",
                    below.shown("RoutingType", input_path, input),
                ),
            ];
            properties.extend(below.output(&path, output(track)));
            objects.push(Object {
                class: "Track",
                path,
                properties,
            });
        }
        // Nothing of the stream goes over the main track: it is what the
        // headphones hear.
        let path = "live_set master_track".to_owned();
        let headphones = (
            Is::Leaves(Output::Headphones),
            Is::Channels(Output::Headphones),
        );
        let mut properties = vec![
            tells("name", fixed("Main")),
            tells("devices", Is::Objects(Vec::new())),
        ];
        properties.extend(below.output(&path, headphones));
        objects.push(Object {
            class: "Track",
            path,
            properties,
        });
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
