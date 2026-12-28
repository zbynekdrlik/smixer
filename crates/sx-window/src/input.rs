//! What somebody does with the window: with a mouse or a finger, and with the
//! keyboard.

use crate::{Spot, Window, WindowError, system};

/// One notch of a wheel, as Windows counts.
pub const NOTCH: i16 = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Move(Spot),
    /// Of the left button, or of a finger.
    Press(Spot),
    Release(Spot),
    /// Away from the person is up. A notch is [`NOTCH`].
    Wheel {
        at: Spot,
        turn: i16,
    },
    /// To where the plug-in has its keyboard: to the field last pressed.
    Text(String),
    Key(Key),
}

/// The keys somebody needs in a field for a value or in a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Enter,
    Escape,
    Backspace,
    Left,
    Up,
    Right,
    Down,
}

/// Works one window. What it holds down is let go when it is dropped.
pub struct Hand(system::Grip);

impl Hand {
    /// # Errors
    ///
    /// Fails when the window is gone, and without a display.
    pub fn new(window: Window) -> Result<Self, WindowError> {
        system::grip(window, false).map(Self)
    }

    /// Also tells the plug-in's process before each input where the hand is, for
    /// the [`answers`](crate::answers) there.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_answers(window: Window) -> Result<Self, WindowError> {
        system::grip(window, true).map(Self)
    }

    /// Does it. That the plug-in took it is seen in the next picture only.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone, when nothing of the plug-in is where it is
    /// to be pressed or turned, and when Windows does not take the message:
    /// nothing may be sent to a program that runs with higher rights. On a
    /// display of X there is one pointer for all windows, so it also fails while
    /// another hand holds something.
    pub fn act(&mut self, input: &Input) -> Result<(), WindowError> {
        self.0.act(input)
    }

    /// Lets go where it is, when it holds something.
    ///
    /// # Errors
    ///
    /// As [`act`](Self::act).
    pub fn let_go(&mut self) -> Result<(), WindowError> {
        self.0.let_go()
    }
}
