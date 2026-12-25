//! Listening to a sound of a program in a browser.
//!
//! The way of the sound: the program that makes it cuts it into frames of
//! 20 ms at 48 kHz (`frames`), its web server makes an Opus packet of each
//! (`encode`), and the page plays the packets as they come over a websocket
//! (`play`). Each is a feature of its own, because they are different programs.
//!
//! On the websocket a binary message is one packet, and a text says why there
//! is no sound; it holds until the next packet.

#[cfg(feature = "encode")]
pub mod encode;
#[cfg(feature = "frames")]
pub mod frames;
#[cfg(feature = "play")]
pub mod play;
pub mod rules;

/// The rate of every frame and packet.
pub const RATE: u32 = 48_000;
/// Samples of one side in a frame: 20 ms.
pub const FRAME: usize = 960;
/// Left and right.
pub const SIDES: usize = 2;
