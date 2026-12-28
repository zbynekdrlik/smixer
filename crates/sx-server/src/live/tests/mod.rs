//! The set and what it says, without a connection.

mod moment;
mod set;

use std::time::Instant;

use fohmixer_proto::stream_proof::{self, HAND1_SYNC, STREAM_TRACK, decide};
use serde_json::Value;
use sx_proto::{
    DanteStatus, Desk, EngineView, Loud, Sending, ServerView, SoundValues, State, Status,
    StreamValues, StripState, StripValues, StripView, SubmasterState, SubmasterView, Values,
};

use super::moment::{Moment, Written};
use super::set::{Is, Set};
use super::site::Section;
use crate::engine::Told;

/// Two hands and a band, one of the strips and one of the submasters without a
/// name in the site file.
fn desk() -> Desk {
    let submaster = |id: &str, name: &str| SubmasterView {
        id: id.into(),
        name: name.into(),
        ..SubmasterView::default()
    };
    let strip = |id: &str, name: &str, submaster: &str| StripView {
        id: id.into(),
        name: name.into(),
        submaster: submaster.into(),
        ..StripView::default()
    };
    Desk {
        submasters: vec![submaster("hands", "HANDS"), submaster("music", "MUSIC")],
        strips: vec![
            strip("hand-1", "HAND 1", "hands"),
            strip("band", "BAND", "music"),
            strip("hand-2", "HAND 2", "hands"),
        ],
        ..Desk::default()
    }
}

fn section() -> Section {
    toml::from_str(&format!(
        r#"
        port = 1
        [[track]]
        strip = "hand-1"
        name = "{HAND1_SYNC}"
        marker = '"HAND 1" +G:MBC:1 +LUFS:-14'
        [[track]]
        strip = "band"
        name = "Band st"
        marker = '"BAND" +G:MBC:3'
        [[track]]
        submaster = "music"
        name = "Music grp"
        marker = '"MUSIC" +G:MBC:4 +LUFS'
        [[track]]
        strip = "gone"
        name = "Gone"
        "#
    ))
    .unwrap()
}

fn state() -> State {
    let strip = |fader_db, pan, muted| StripState {
        auto: false,
        fader_db,
        pan,
        muted,
        source: "cable".into(),
        sources: Default::default(),
        point_lufs: None,
    };
    let submaster = |fader_db, muted| SubmasterState {
        fader_db,
        muted,
        point_lufs: None,
        by_hand: false,
    };
    State {
        strips: [
            ("hand-1".into(), strip(0.0, 0.0, false)),
            ("hand-2".into(), strip(-6.0, 0.5, true)),
            ("band".into(), strip(-90.0, 0.0, false)),
        ]
        .into(),
        submasters: [
            ("hands".into(), submaster(0.0, false)),
            ("music".into(), submaster(-12.0, true)),
        ]
        .into(),
        ..State::default()
    }
}

fn values() -> Values {
    let sound = |after: [f32; 2], before: Option<[f32; 2]>, short_term| SoundValues {
        peak: after,
        before,
        loud: Loud {
            short_term: Some(short_term),
            ..Loud::default()
        },
        input: Loud::default(),
    };
    let strip = |sound| StripValues {
        sound,
        ..StripValues::default()
    };
    Values {
        strips: vec![
            strip(sound([-20.0, -10.0], Some([-20.0, -10.0]), -21.0)),
            strip(sound([-120.0; 2], Some([-1.0; 2]), -22.0)),
            strip(sound([-120.0; 2], Some([-30.0, -40.0]), -23.0)),
        ],
        submasters: vec![
            sound([-9.0; 2], Some([-9.0; 2]), -24.0),
            sound([-120.0; 2], Some([-8.0; 2]), -25.0),
        ],
        stream: StreamValues {
            sound: sound([-3.0, -4.0], None, -14.0),
            ..StreamValues::default()
        },
        ..Values::default()
    }
}

fn told() -> Told {
    let send = |label: &str| Sending {
        label: label.into(),
        receivers: 0,
    };
    Told {
        server: ServerView {
            version: String::new(),
            engine: Some(EngineView {
                version: String::new(),
                run: String::new(),
            }),
            ..ServerView::default()
        },
        desk: Some(desk()),
        state: Some(state()),
        status: Some(Status {
            dante: Some(DanteStatus {
                send: ["Out L", "Out R", "Ear L", "Ear R"].map(send).into(),
                ..DanteStatus::default()
            }),
            ..Status::default()
        }),
        values: Some((Instant::now(), values())),
        ..Told::default()
    }
}

/// The set at a moment, to be asked.
struct Asked {
    set: Set,
    moment: Moment,
    written: Written,
}

fn asked(told: Told) -> Asked {
    asked_by(told, &section())
}

fn asked_by(told: Told, section: &Section) -> Asked {
    let (desk, moment) = Moment::of(told).unwrap();
    Asked {
        set: Set::new(&desk, section),
        moment,
        written: Written::default(),
    }
}

impl Asked {
    fn is(&self, path: &str, property: &str) -> &Is {
        let id = self.set.find(&path.into()).unwrap().unwrap();
        let object = self.set.object(id).unwrap();
        &object.property(property).unwrap().is
    }

    fn get(&self, path: &str, property: &str) -> Value {
        let is = self.is(path, property);
        self.moment.read(&self.set, &self.written, is)
    }

    fn number(&self, path: &str, property: &str) -> f64 {
        self.get(path, property).as_f64().unwrap()
    }

    fn text(&self, path: &str) -> String {
        self.moment.text(self.is(path, "value")).unwrap()
    }

    fn error(&self, target: &Value) -> (&'static str, String) {
        let failure = self.set.find(target).unwrap_err();
        (failure.class, failure.to_string())
    }

    /// The names of a list.
    fn names(&self, path: &str, property: &str) -> Vec<String> {
        let list = self.get(path, property);
        let list = list.as_array().unwrap().iter();
        list.map(|object| object["name"].as_str().unwrap().into())
            .collect()
    }

    /// The proof fohmixer's hub makes of what it reads.
    fn proof(&self) -> Result<stream_proof::Proof, String> {
        let tracks = self.get("live_set", "tracks");
        let tracks = tracks.as_array().unwrap();
        let text = |path: &str, property| self.get(path, property).as_str().unwrap().to_owned();
        let output = |path: &str| stream_proof::Output {
            kind: text(&format!("{path} output_routing_type"), "display_name"),
            channel: text(&format!("{path} output_routing_channel"), "display_name"),
        };
        let read = tracks.iter().map(|track| {
            let path = track["path"].as_str().unwrap();
            let group = self.get(path, "group_track");
            stream_proof::Track {
                name: text(path, "name"),
                mute: self.get(path, "mute").as_bool().unwrap(),
                group: self.get(path, "is_foldable").as_bool().unwrap(),
                parent: tracks.iter().position(|is| is["$ref"] == group["$ref"]),
                output: output(path),
                sends: 0,
            }
        });
        let stream = format!("live_set tracks[name={STREAM_TRACK}] input_routing_type");
        decide(&stream_proof::Set {
            tracks: read.collect(),
            returns: Vec::new(),
            main: output("live_set master_track"),
            stream_input: Some(text(&stream, "display_name")),
        })
    }
}
