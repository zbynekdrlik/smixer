//! The window of a plug-in as the page has it, over a WebSocket of its own:
//! pictures of it one way, the hand of whoever works it the other way.

use serde::{Deserialize, Serialize};

use crate::InsertId;

/// What the page says there. The first message is [`Show`](ToWindow::Show); all
/// places are those of the plug-in's part of the window, in its pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum ToWindow {
    /// The window of the plug-in `plugin` of the chain `insert`. It is opened
    /// when it is not open yet.
    Show {
        insert: InsertId,
        plugin: usize,
        /// Shown small, among others: a picture a second is enough.
        #[serde(default)]
        small: bool,
    },
    /// The picture with this number is there; the next one may come.
    Seen {
        picture: u64,
    },
    Move {
        x: i32,
        y: i32,
    },
    /// With the left button, or a finger.
    Press {
        x: i32,
        y: i32,
    },
    Release {
        x: i32,
        y: i32,
    },
    /// So many notches of the wheel; more than nothing is away from the person.
    Wheel {
        x: i32,
        y: i32,
        notches: f64,
    },
    /// Into the field pressed last.
    Text {
        text: String,
    },
    Key {
        key: WindowKey,
    },
}

/// The keys somebody needs in a field for a value or in a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowKey {
    Enter,
    Escape,
    Backspace,
    Left,
    Up,
    Right,
    Down,
}

/// What the server says there besides the pictures, which are messages of bytes:
/// a [`PictureHead`] and then a JPEG.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum FromWindow {
    /// The window is there though nothing in it changes, once a second.
    There,
    /// The last thing asked for was not done, and the window goes on.
    Missed { why: Missed },
    /// There are no more pictures.
    Ended { why: Ended },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Missed {
    /// The engine has nobody work in it now: the saved tuning is heard, say.
    NotNow,
    /// Nothing of the plug-in is at that place.
    Nothing,
    /// No field of the plug-in was pressed that takes text.
    NoField,
    /// Somebody else holds something in the window, or in another one that has
    /// the same pointer.
    Held,
    /// The keyboard of the plug-ins' display lacks this sign.
    NoKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ended {
    /// It could not be opened.
    NotOpened,
    /// The engine that runs is older than the page.
    Older,
    /// It is not there any more.
    Gone,
    /// Somebody opened the window of another plug-in of the same chain. Only one
    /// of a chain can be open.
    Other,
    /// It is there, but Windows gives no pictures of it.
    NoPicture,
    /// Nobody is logged in any more.
    LoggedOut,
}

/// What stands before the JPEG of a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PictureHead {
    /// The first one has 1.
    pub number: u64,
    /// Of the picture, in pixels.
    pub width: u32,
    pub height: u32,
    /// Where the corner of the plug-in's part lies in the picture: a menu may
    /// stick out to the left or above.
    pub left: i32,
    pub top: i32,
}

impl PictureHead {
    pub const LENGTH: usize = 24;

    #[must_use]
    pub fn bytes(&self) -> [u8; Self::LENGTH] {
        let mut bytes = [0; Self::LENGTH];
        bytes[..8].copy_from_slice(&self.number.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.width.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.height.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.left.to_le_bytes());
        bytes[20..].copy_from_slice(&self.top.to_le_bytes());
        bytes
    }

    /// The head of a message, and the JPEG behind it.
    #[must_use]
    pub fn read(message: &[u8]) -> Option<(Self, &[u8])> {
        let (number, rest) = message.split_first_chunk()?;
        let (width, rest) = rest.split_first_chunk()?;
        let (height, rest) = rest.split_first_chunk()?;
        let (left, rest) = rest.split_first_chunk()?;
        let (top, jpeg) = rest.split_first_chunk()?;
        let head = Self {
            number: u64::from_le_bytes(*number),
            width: u32::from_le_bytes(*width),
            height: u32::from_le_bytes(*height),
            left: i32::from_le_bytes(*left),
            top: i32::from_le_bytes(*top),
        };
        Some((head, jpeg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Place;

    #[test]
    fn a_picture_comes_as_it_went() {
        let head = PictureHead {
            number: 5_000_000_000,
            width: 1_200,
            height: 801,
            left: -3,
            top: 70_000,
        };
        let mut message = head.bytes().to_vec();
        assert_eq!(PictureHead::read(&message), Some((head, &[][..])));
        message.extend([1, 2, 3]);
        assert_eq!(PictureHead::read(&message), Some((head, &[1, 2, 3][..])));
        assert_eq!(PictureHead::read(&message[..23]), None);
    }

    #[test]
    fn what_the_page_says_is_short_text() {
        let show = ToWindow::Show {
            insert: InsertId {
                at: Place::Submaster("speech".into()),
                nth: 0,
            },
            plugin: 1,
            small: true,
        };
        let key = ToWindow::Key {
            key: WindowKey::Backspace,
        };
        for (said, text) in [
            (
                show,
                r#"{"do":"show","insert":{"at":{"submaster":"speech"},"nth":0},"plugin":1,"small":true}"#,
            ),
            (key, r#"{"do":"key","key":"backspace"}"#),
            (
                ToWindow::Move { x: 1, y: -2 },
                r#"{"do":"move","x":1,"y":-2}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&said).unwrap(), text);
            assert_eq!(serde_json::from_str::<ToWindow>(text).unwrap(), said);
        }
    }
}
