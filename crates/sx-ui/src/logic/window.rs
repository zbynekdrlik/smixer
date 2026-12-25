//! The window of a plug-in in the page: where a finger is in it, and what a key
//! is for it.

use sx_proto::{Ended, PictureHead, ToWindow, WindowKey};

/// Why there are no more pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// The server said so.
    Ended(Ended),
    /// Nothing comes from the server any more.
    Lost,
}

/// How many units of a wheel are one notch, for each way a browser counts:
/// pixels, lines, pages.
const NOTCH: [f64; 3] = [100.0, 3.0, 1.0];
/// More at once is a slip of the hand.
const MOST: f64 = 5.0;

/// The place in the plug-in's window for one `at` in its picture, which is shown
/// `wide` and `high`. Nothing while it is not shown.
#[must_use]
pub fn spot(head: &PictureHead, at: (f64, f64), (wide, high): (f64, f64)) -> Option<(i32, i32)> {
    if wide <= 0.0 || high <= 0.0 {
        return None;
    }
    let pixel = |at: f64, shown: f64, all: u32| (at * f64::from(all) / shown).floor() as i32;
    Some((
        pixel(at.0, wide, head.width) - head.left,
        pixel(at.1, high, head.height) - head.top,
    ))
}

/// The notches of a wheel that turned by `delta`, counted as the browser says
/// (`mode`). Away from the person is up, which a browser counts as less.
#[must_use]
pub fn notches(delta: f64, mode: u32) -> f64 {
    let one = usize::try_from(mode).ok().and_then(|mode| NOTCH.get(mode));
    (-delta / one.unwrap_or(&NOTCH[0])).clamp(-MOST, MOST)
}

/// What a key is for the plug-in; nothing for those that are the browser's.
#[must_use]
pub fn key(name: &str, with_control: bool) -> Option<ToWindow> {
    if with_control {
        return None;
    }
    let key = match name {
        "Enter" => WindowKey::Enter,
        "Escape" => WindowKey::Escape,
        "Backspace" => WindowKey::Backspace,
        "ArrowLeft" => WindowKey::Left,
        "ArrowUp" => WindowKey::Up,
        "ArrowRight" => WindowKey::Right,
        "ArrowDown" => WindowKey::Down,
        // The others have names of more than one letter.
        _ if name.chars().count() == 1 => {
            return Some(ToWindow::Text { text: name.into() });
        }
        _ => return None,
    };
    Some(ToWindow::Key { key })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finger_is_where_the_picture_shows_it() {
        let head = PictureHead {
            number: 1,
            width: 1_000,
            height: 600,
            left: 0,
            top: 0,
        };
        let of = |head: &PictureHead, at| spot(head, at, (500.0, 300.0));
        assert_eq!(of(&head, (0.0, 0.0)), Some((0, 0)));
        assert_eq!(of(&head, (250.0, 149.6)), Some((500, 299)));
        // A menu sticks out to the left and above.
        let menu = PictureHead {
            left: 40,
            top: 10,
            ..head
        };
        assert_eq!(of(&menu, (10.0, 10.0)), Some((-20, 10)));
        assert_eq!(spot(&head, (1.0, 1.0), (0.0, 300.0)), None);
        assert_eq!(spot(&head, (1.0, 1.0), (500.0, 0.0)), None);
    }

    #[test]
    fn a_wheel_turns_by_notches() {
        assert_eq!(notches(100.0, 0), -1.0);
        assert_eq!(notches(-25.0, 0), 0.25);
        assert_eq!(notches(3.0, 1), -1.0);
        assert_eq!(notches(-1.0, 2), 1.0);
        assert_eq!(notches(-100.0, 7), 1.0);
        assert_eq!([-9_000.0, 9_000.0].map(|d| notches(d, 0)), [5.0, -5.0]);
    }

    #[test]
    fn keys_go_to_the_plug_in_and_shortcuts_to_the_browser() {
        let text = |text: &str| Some(ToWindow::Text { text: text.into() });
        assert_eq!(key("5", false), text("5"));
        assert_eq!(key("š", false), text("š"));
        assert_eq!(key("r", true), None);
        assert_eq!(key("Shift", false), None);
        for (name, wanted) in [
            ("Enter", WindowKey::Enter),
            ("Escape", WindowKey::Escape),
            ("Backspace", WindowKey::Backspace),
            ("ArrowLeft", WindowKey::Left),
            ("ArrowUp", WindowKey::Up),
            ("ArrowRight", WindowKey::Right),
            ("ArrowDown", WindowKey::Down),
        ] {
            assert_eq!(key(name, false), Some(ToWindow::Key { key: wanted }));
            assert_eq!(key(name, true), None);
        }
    }
}
