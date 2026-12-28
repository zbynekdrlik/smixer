//! The hand: the pointer and the keyboard of the display.
//!
//! There is one of each for all windows on it, so a hand that holds something
//! keeps the others from moving the pointer until it lets go.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConfigureWindowAux, ConnectionExt as _, InputFocus,
    KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, StackMode,
};
use x11rb::protocol::xtest::ConnectionExt as _;

use super::Display;
use crate::{Input, Key, NOTCH, Spot, Window, WindowError};

/// X's numbers of the buttons. A wheel is two of them.
const LEFT: u8 = 1;
const WHEEL_UP: u8 = 4;
const WHEEL_DOWN: u8 = 5;

const SHIFT: u32 = 0xffe1;

/// Which hand holds something.
static HOLDS: Mutex<Option<u64>> = Mutex::new(None);

fn holds() -> MutexGuard<'static, Option<u64>> {
    HOLDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// It needs no answers.
pub(crate) fn grip(window: Window, _: bool) -> Result<Grip, WindowError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let display = Display::open()?;
    display.found(window)?;
    display.to.xtest_get_version(2, 2)?.reply()?;
    Ok(Grip {
        display,
        window,
        number: NEXT.fetch_add(1, Ordering::Relaxed),
        has_pressed: false,
        turned: 0,
    })
}

pub(crate) struct Grip {
    display: Display,
    window: Window,
    /// Which hand this is.
    number: u64,
    has_pressed: bool,
    /// What the wheel turned beyond its last whole notch.
    turned: i16,
}

impl Grip {
    pub(crate) fn act(&mut self, input: &Input) -> Result<(), WindowError> {
        let own = self.display.found(self.window)?;
        let corner = self.display.area(own)?;
        let on_display = |spot: &Spot| Spot {
            x: corner.left.saturating_add(spot.x),
            y: corner.top.saturating_add(spot.y),
        };
        let mut holder = holds();
        let is_free = holder.is_none_or(|holder| holder == self.number);
        match input {
            Input::Move(spot) => {
                let spot = on_display(spot);
                let is_in = || self.display.under(self.window, spot).map(|at| at.is_some());
                if holder.is_some_and(|holder| holder == self.number) || is_free && is_in()? {
                    self.go(spot)?;
                }
                Ok(())
            }
            Input::Release(spot) => {
                if *holder == Some(self.number) {
                    self.go(on_display(spot))?;
                    self.release(&mut holder)?;
                }
                Ok(())
            }
            _ if !is_free => Err(WindowError::Held),
            Input::Press(spot) => {
                // A second press without a release: the release was lost.
                self.release(&mut holder)?;
                self.reach(on_display(spot), *spot)?;
                self.has_pressed = true;
                self.fake(BUTTON_PRESS_EVENT, LEFT)?;
                *holder = Some(self.number);
                Ok(())
            }
            Input::Wheel { at, turn } => {
                self.reach(on_display(at), *at)?;
                let turned = self.turned.saturating_add(*turn);
                self.turned = turned % NOTCH;
                let button = if turned > 0 { WHEEL_UP } else { WHEEL_DOWN };
                for _ in 0..(turned / NOTCH).unsigned_abs() {
                    self.fake(BUTTON_PRESS_EVENT, button)?;
                    self.fake(BUTTON_RELEASE_EVENT, button)?;
                }
                Ok(())
            }
            Input::Text(text) => {
                self.take_keyboard(own)?;
                for character in text.chars().filter(|character| !character.is_control()) {
                    self.strike(sign(character))?;
                }
                Ok(())
            }
            Input::Key(key) => {
                self.take_keyboard(own)?;
                self.strike(match key {
                    Key::Enter => 0xff0d,
                    Key::Escape => 0xff1b,
                    Key::Backspace => 0xff08,
                    Key::Left => 0xff51,
                    Key::Up => 0xff52,
                    Key::Right => 0xff53,
                    Key::Down => 0xff54,
                })
            }
        }
    }

    pub(crate) fn let_go(&mut self) -> Result<(), WindowError> {
        self.release(&mut holds())
    }

    fn release(&self, holder: &mut Option<u64>) -> Result<(), WindowError> {
        if holder.take_if(|holder| *holder == self.number).is_some() {
            self.fake(BUTTON_RELEASE_EVENT, LEFT)?;
        }
        Ok(())
    }

    /// Goes to `spot` on the display, which is `seen` in the picture, and has the
    /// plug-in's window in front there: the pointer meets what lies on top.
    fn reach(&self, spot: Spot, seen: Spot) -> Result<(), WindowError> {
        let to = &self.display.to;
        let there = self.display.under(self.window, spot)?;
        there.ok_or(WindowError::Nothing(seen))?;
        let menus = self.display.menus_of(self.window)?;
        let menus = menus.into_iter().rev().map(|(menu, _)| menu);
        let how = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        for window in std::iter::once(self.display.found(self.window)?).chain(menus) {
            to.configure_window(window, &how)?.ignore_error();
        }
        self.go(spot)
    }

    fn go(&self, spot: Spot) -> Result<(), WindowError> {
        let side = |value: i32| value.clamp(0, i16::MAX.into()) as i16;
        let (x, y) = (side(spot.x), side(spot.y));
        let (to, root) = (&self.display.to, self.display.root);
        let moved = to.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)?;
        Ok(moved.check()?)
    }

    /// Has a button or a key go down or up.
    fn fake(&self, what: u8, which: u8) -> Result<(), WindowError> {
        let (to, root) = (&self.display.to, self.display.root);
        Ok(to
            .xtest_fake_input(what, which, 0, root, 0, 0, 0)?
            .check()?)
    }

    /// The keys go to the plug-in's own window, also those for its menus. Many
    /// plug-ins take them by a press only.
    fn take_keyboard(&self, own: u32) -> Result<(), WindowError> {
        if !self.has_pressed {
            return Err(WindowError::NoField);
        }
        let to = &self.display.to;
        if to.get_input_focus()?.reply()?.focus != own {
            to.set_input_focus(InputFocus::PARENT, own, x11rb::CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }

    /// Strikes the key with this sign on it.
    fn strike(&self, sign: u32) -> Result<(), WindowError> {
        let setup = self.display.to.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let keys = self
            .display
            .to
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        let each = usize::from(keys.keysyms_per_keycode).max(1);
        // The first sign of a key is it alone, the second one with shift.
        let key = |sign: u32, nth: usize| {
            let mut keys = keys.keysyms.chunks_exact(each);
            let at = keys.position(|signs| signs.get(nth) == Some(&sign))?;
            Some(first + at as u8)
        };
        let shift = key(SHIFT, 0);
        let (struck, with) = match (key(sign, 0), key(sign, 1), shift) {
            (Some(struck), ..) => (struck, None),
            (None, Some(struck), Some(shift)) => (struck, Some(shift)),
            _ => {
                let what = format!("the keyboard of the display has no sign {sign:#x}");
                return Err(WindowError::Refused(what));
            }
        };
        if let Some(shift) = with {
            self.fake(KEY_PRESS_EVENT, shift)?;
        }
        self.fake(KEY_PRESS_EVENT, struck)?;
        self.fake(KEY_RELEASE_EVENT, struck)?;
        if let Some(shift) = with {
            self.fake(KEY_RELEASE_EVENT, shift)?;
        }
        Ok(())
    }
}

/// X's number for a character: its own up to 0xff, above that behind a mark.
fn sign(character: char) -> u32 {
    match u32::from(character) {
        own @ ..0x100 => own,
        other => 0x0100_0000 + other,
    }
}

impl Drop for Grip {
    fn drop(&mut self) {
        // The window may be gone long since. Then nobody misses this.
        let mut holder = holds();
        let _ = self.release(&mut holder);
        // Nothing lights up under a pointer that nobody moves any more.
        if holder.is_none() {
            let side = i32::from(i16::MAX);
            let _ = self.go(Spot { x: side, y: side });
        }
    }
}
