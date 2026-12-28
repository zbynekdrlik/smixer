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
                let button = if turned.is_positive() {
                    WHEEL_UP
                } else {
                    WHEEL_DOWN
                };
                for _ in 0..(turned / NOTCH).unsigned_abs() {
                    self.fake(BUTTON_PRESS_EVENT, button)?;
                    self.fake(BUTTON_RELEASE_EVENT, button)?;
                }
                Ok(())
            }
            Input::Text(text) => {
                self.take_keyboard(own)?;
                let keyboard = self.keyboard()?;
                let signs = text.chars().filter(|character| !character.is_control());
                // Either all of it is typed, or nothing.
                let keys: Vec<_> = signs
                    .map(|character| keyboard.keys(character, sign(character)))
                    .collect::<Result<_, _>>()?;
                self.strike(&keys.concat())
            }
            Input::Key(key) => {
                self.take_keyboard(own)?;
                let (name, sign) = match key {
                    Key::Enter => ('⏎', 0xff0d),
                    Key::Escape => ('⎋', 0xff1b),
                    Key::Backspace => ('⌫', 0xff08),
                    Key::Left => ('←', 0xff51),
                    Key::Up => ('↑', 0xff52),
                    Key::Right => ('→', 0xff53),
                    Key::Down => ('↓', 0xff54),
                };
                self.strike(&self.keyboard()?.keys(name, sign)?)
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
        // The pointer does not leave the display, but a window may.
        let is_on = self.display.area(self.display.root)?.has(spot);
        let there = self.display.under(self.window, spot)?;
        there.filter(|_| is_on).ok_or(WindowError::Nothing(seen))?;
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

    /// The keys go to the plug-in's own window, also those for its menus, unless
    /// one of these has taken the keyboard. Many plug-ins take them by a press
    /// only.
    fn take_keyboard(&self, own: u32) -> Result<(), WindowError> {
        if !self.has_pressed {
            return Err(WindowError::NoField);
        }
        let to = &self.display.to;
        let has = to.get_input_focus()?.reply()?.focus;
        let menus = self.display.menus_of(self.window)?;
        if has != own && menus.iter().all(|(menu, _)| *menu != has) {
            to.set_input_focus(InputFocus::PARENT, own, x11rb::CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }

    fn keyboard(&self) -> Result<Keyboard, WindowError> {
        let to = &self.display.to;
        let (first, last) = (to.setup().min_keycode, to.setup().max_keycode);
        let all = (first..=last).len() as u8;
        let keys = to.get_keyboard_mapping(first, all)?.reply()?;
        Ok(Keyboard {
            first,
            each: usize::from(keys.keysyms_per_keycode).max(1),
            signs: keys.keysyms,
        })
    }

    /// Has the keys go down and up. All of it is on its way before the first
    /// answer comes: a key that waited for that would be repeated.
    fn strike(&self, keys: &[(u8, u8)]) -> Result<(), WindowError> {
        let (to, root) = (&self.display.to, self.display.root);
        let struck: Vec<_> = keys
            .iter()
            .map(|(what, key)| to.xtest_fake_input(*what, *key, 0, root, 0, 0, 0))
            .collect::<Result<_, _>>()?;
        for key in struck {
            key.check()?;
        }
        Ok(())
    }
}

/// Which signs are on the display's keys.
struct Keyboard {
    first: u8,
    /// So many signs belong to each key.
    each: usize,
    signs: Vec<u32>,
}

impl Keyboard {
    /// What the keys do to type `sign`, which is for `character`.
    fn keys(&self, character: char, sign: u32) -> Result<Vec<(u8, u8)>, WindowError> {
        let (down, up) = (KEY_PRESS_EVENT, KEY_RELEASE_EVENT);
        // The first sign of a key is it alone, the second one with shift.
        match (self.key(sign, 0), self.key(sign, 1), self.key(SHIFT, 0)) {
            (Some(key), ..) => Ok(vec![(down, key), (up, key)]),
            (None, Some(key), Some(shift)) => {
                Ok(vec![(down, shift), (down, key), (up, key), (up, shift)])
            }
            _ => Err(WindowError::NoKey(character)),
        }
    }

    /// The key that has `sign` as its nth one.
    fn key(&self, sign: u32, nth: usize) -> Option<u8> {
        let mut keys = self.signs.chunks_exact(self.each);
        let at = keys.position(|signs| signs.get(nth) == Some(&sign))?;
        Some(self.first + at as u8)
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
