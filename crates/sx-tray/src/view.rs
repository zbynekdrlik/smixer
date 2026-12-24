//! How smixer is, as an icon and a line.

use serde::Deserialize;

/// What the server says at `/api/status`, as far as the icon needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Status {
    pub version: String,
    /// `ok`, `warn` or `bad`.
    pub health: String,
    /// `on` or `off`.
    pub state: String,
    pub problems: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Green,
    Yellow,
    Red,
    /// Nobody answers, or it is switched off.
    Grey,
}

impl Light {
    fn colour(self) -> [u8; 3] {
        match self {
            Self::Green => [0x36, 0xd6, 0x7a],
            Self::Yellow => [0xf5, 0xa6, 0x23],
            Self::Red => [0xff, 0x47, 0x57],
            Self::Grey => [0x9a, 0x9a, 0xb4],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub light: Light,
    pub line: String,
}

/// The longest text Windows shows over an icon.
const LONGEST: usize = 127;

/// What is shown for `status`; `None` when the server does not answer.
#[must_use]
pub fn view(status: Option<&Status>) -> View {
    let Some(status) = status else {
        return View {
            light: Light::Grey,
            line: "smixer: the server does not answer".into(),
        };
    };
    let (light, how) = match (status.state.as_str(), status.health.as_str()) {
        ("off", _) => (Light::Grey, "switched off"),
        (_, "ok") => (Light::Green, "all is well"),
        (_, "warn") => (Light::Yellow, "look at it"),
        _ => (Light::Red, "something is wrong"),
    };
    let mut line = format!("smixer {}: {how}", status.version);
    if let (Some(problem), false) = (status.problems.first(), light == Light::Green) {
        line = format!("smixer {}: {problem}", status.version);
    }
    if line.chars().count() > LONGEST {
        line = line
            .chars()
            .take(LONGEST - 3)
            .chain("...".chars())
            .collect();
    }
    View { light, line }
}

/// The icon is as wide and high as this.
pub const SIZE: u32 = 32;

/// Three faders in the light's colour, as RGBA.
#[must_use]
pub fn picture(light: Light) -> Vec<u8> {
    // Each fader: where its slot is from the left, and its cap from above.
    const FADERS: [(u32, u32); 3] = [(6, 18), (16, 7), (26, 13)];
    let [r, g, b] = light.colour();
    let drawn = |x: u32, y: u32| {
        FADERS.iter().any(|(slot, cap)| {
            let on_slot = x.abs_diff(*slot) <= 1 && (3..29).contains(&y);
            let on_cap = x.abs_diff(*slot) <= 4 && y.abs_diff(*cap) <= 3;
            on_slot || on_cap
        })
    };
    let pixels = (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y)));
    pixels
        .flat_map(|(x, y)| if drawn(x, y) { [r, g, b, 255] } else { [0; 4] })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: &str, health: &str, problems: &[&str]) -> Status {
        Status {
            version: "1.2.3".into(),
            health: health.into(),
            state: state.into(),
            problems: problems.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    #[test]
    fn the_light_and_the_line_say_how_it_is() {
        let say = |state, health, problems: &[&str]| {
            let View { light, line } = view(Some(&status(state, health, problems)));
            (light, line)
        };
        let line = |text: &str| format!("smixer 1.2.3: {text}");
        assert_eq!(say("on", "ok", &[]), (Light::Green, line("all is well")));
        assert_eq!(say("on", "ok", &["x"]), (Light::Green, line("all is well")));
        assert_eq!(say("on", "warn", &[]), (Light::Yellow, line("look at it")));
        assert_eq!(say("on", "warn", &["a", "b"]), (Light::Yellow, line("a")));
        assert_eq!(
            say("on", "bad", &[]),
            (Light::Red, line("something is wrong"))
        );
        assert_eq!(say("off", "ok", &[]), (Light::Grey, line("switched off")));
        assert_eq!(view(None).light, Light::Grey);
    }

    #[test]
    fn a_long_line_is_cut_for_windows() {
        let long = "č".repeat(200);
        let line = view(Some(&status("on", "bad", &[&long]))).line;
        assert_eq!(line.chars().count(), LONGEST);
        assert!(line.ends_with("č..."));
        // One that just fits stays whole.
        let fits = "č".repeat(LONGEST - "smixer 1.2.3: ".len());
        let line = view(Some(&status("on", "bad", &[&fits]))).line;
        assert!(line.ends_with(&fits), "{line}");
    }

    #[test]
    fn the_server_s_answer_is_understood() {
        let text = r#"{ "app": "smixer", "version": "0.4.0", "health": "warn", "state": "on",
                        "problems": ["p"], "uptime_s": 3 }"#;
        let status: Status = serde_json::from_str(text).unwrap();
        assert_eq!(view(Some(&status)).line, "smixer 0.4.0: p");
    }

    #[test]
    fn the_picture_has_the_light_s_colour() {
        let lights = [Light::Green, Light::Yellow, Light::Red, Light::Grey];
        let colours = std::collections::BTreeSet::from(lights.map(Light::colour));
        assert_eq!(colours.len(), 4, "each has its own");
        for light in lights {
            let picture = picture(light);
            assert_eq!(picture.len(), (SIZE * SIZE * 4) as usize);
            let (pixels, _) = picture.as_chunks::<4>();
            let [r, g, b] = light.colour();
            let drawn = pixels
                .iter()
                .filter(|pixel| **pixel == [r, g, b, 255])
                .count();
            // Three slots of 3 by 26, and what three caps of 9 by 7 add to them.
            assert_eq!(drawn, 3 * 3 * 26 + 3 * 6 * 7);
            assert_eq!(
                pixels.iter().filter(|pixel| **pixel == [0; 4]).count(),
                1024 - drawn
            );
        }
    }
}
