//! The steps file of `sx-probe window`: what to do in the window, a step in
//! each line. Places are pixels of the picture before.
//!
//! ```text
//! # an empty line and one with this sign are nothing
//! move 100 40
//! press 100 40
//! drag 100 40 220 40
//! drag 100 40 220 40 at once
//! wheel 100 40 -3
//! text "-6.5"
//! key Enter
//! set 17 0.5
//! wait 500
//! picture
//! ```

use std::str::FromStr;
use std::time::Duration;

use sx_window::Key;

/// A place in the picture.
pub type Pixel = (i32, i32);

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Move(Pixel),
    /// Down and up again.
    Press(Pixel),
    /// At the pace of a hand, or everything in one go.
    Drag {
        from: Pixel,
        to: Pixel,
        at_once: bool,
    },
    /// So many notches, up is more.
    Wheel(Pixel, i16),
    Text(String),
    Key(Key),
    /// Not in the window: the setting `0`, to a value from 0 to 1.
    Set(u64, f64),
    Wait(Duration),
    /// There is a picture after every step; this one does nothing else.
    Picture,
}

/// The steps in `text`, each with its line.
pub fn read(text: &str) -> Result<Vec<(String, Step)>, String> {
    let lines = text.lines().map(str::trim).zip(1..);
    lines
        .filter(|(line, _)| !line.is_empty() && !line.starts_with('#'))
        .map(|(line, number)| match step(line) {
            Some(step) => Ok((line.to_owned(), step)),
            None => Err(format!("line {number} is no step: {line}")),
        })
        .collect()
}

fn step(line: &str) -> Option<Step> {
    let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    if what == "text" {
        let text = rest.strip_prefix('"')?.strip_suffix('"')?;
        return Some(Step::Text(text.to_owned()));
    }
    let words: Vec<&str> = rest.split_whitespace().collect();
    Some(match (what, words.as_slice()) {
        ("move", [x, y]) => Step::Move(pixel(x, y)?),
        ("press", [x, y]) => Step::Press(pixel(x, y)?),
        ("drag", [x, y, to_x, to_y, end @ ..]) => Step::Drag {
            from: pixel(x, y)?,
            to: pixel(to_x, to_y)?,
            at_once: match end {
                [] => false,
                ["at", "once"] => true,
                _ => return None,
            },
        },
        ("wheel", [x, y, notches]) => Step::Wheel(pixel(x, y)?, number(notches)?),
        ("key", [name]) => Step::Key(key(name)?),
        ("set", [id, value]) => {
            let value = number(value).filter(|value| (0.0..=1.0).contains(value))?;
            Step::Set(number(id)?, value)
        }
        ("wait", [milliseconds]) => Step::Wait(Duration::from_millis(number(milliseconds)?)),
        ("picture", []) => Step::Picture,
        _ => return None,
    })
}

fn number<T: FromStr>(word: &str) -> Option<T> {
    word.parse().ok()
}

fn pixel(x: &str, y: &str) -> Option<Pixel> {
    Some((number(x)?, number(y)?))
}

fn key(name: &str) -> Option<Key> {
    Some(match name {
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Backspace" => Key::Backspace,
        "Left" => Key::Left,
        "Up" => Key::Up,
        "Right" => Key::Right,
        "Down" => Key::Down,
        _ => return None,
    })
}

/// The places a hand goes through on its way, the last one too: six pixels at a
/// time, but at least ten and at most sixty.
pub fn path(from: Pixel, to: Pixel) -> Vec<Pixel> {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let count = (x.abs().max(y.abs()) / 6).clamp(10, 60);
    (1..=count)
        .map(|step| (from.0 + x * step / count, from.1 + y * step / count))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_is_read() {
        let text = "\u{20}
            # nothing
            move 100 -4
            press 1 2
            drag 100 40 220 41
            drag 1 2 3 4 at once
            wheel 5 6 -3
            text \"-6.5 dB, \"loud\"\"
            key Enter
            set 17 0.5
            wait 500
            picture
        ";
        let steps = read(text).unwrap();
        assert_eq!(steps[0].0, "move 100 -4");
        let steps: Vec<Step> = steps.into_iter().map(|(_, step)| step).collect();
        let drag = |from, to, at_once| Step::Drag { from, to, at_once };
        assert_eq!(
            steps,
            [
                Step::Move((100, -4)),
                Step::Press((1, 2)),
                drag((100, 40), (220, 41), false),
                drag((1, 2), (3, 4), true),
                Step::Wheel((5, 6), -3),
                Step::Text("-6.5 dB, \"loud\"".into()),
                Step::Key(Key::Enter),
                Step::Set(17, 0.5),
                Step::Wait(Duration::from_millis(500)),
                Step::Picture,
            ]
        );
    }

    #[test]
    fn a_line_that_is_no_step_is_named() {
        for line in [
            "jump 1 2",
            "move 1",
            "move 1 two",
            "press 1 2 3",
            "drag 1 2 3 4 slowly",
            "wheel 1 2 0.5",
            "text loud",
            "key enter",
            "set 17 1.1",
            "set 17 -0.1",
            "wait",
            "picture 1",
        ] {
            let said = read(&format!("picture\n\n{line}\n")).unwrap_err();
            assert_eq!(said, format!("line 3 is no step: {line}"));
        }
    }

    #[test]
    fn a_hand_goes_all_the_way_in_small_steps() {
        let way = path((100, 40), (220, 28));
        assert_eq!(way.len(), 20);
        assert_eq!(way[0], (106, 40));
        assert_eq!(way.last(), Some(&(220, 28)));
        assert_eq!(path((5, 5), (5, 8)).len(), 10);
        assert_eq!(path((0, 0), (0, -2000)).len(), 60);
        assert_eq!(path((0, 0), (0, -2000)).last(), Some(&(0, -2000)));
    }
}
