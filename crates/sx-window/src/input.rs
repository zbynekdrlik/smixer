//! What somebody does with the window: with a mouse or a finger, and with the
//! keyboard.
//!
//! Each input becomes the messages Windows itself would put into the queue of
//! the plug-in's window. Windows' own ways to act for somebody (`SendInput`, the
//! pointer, touch) act on whatever lies in front on the screen, so they are of
//! no use for a window behind the others.

use crate::answers::Mark;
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

impl Key {
    /// Windows' code of it, and its place on the keyboard. The first keyboards
    /// had no arrows of their own, so Windows counts them from 0x100 on.
    fn codes(self) -> (usize, u32) {
        match self {
            Self::Enter => (0x0d, 0x01c),
            Self::Escape => (0x1b, 0x001),
            Self::Backspace => (0x08, 0x00e),
            Self::Left => (0x25, 0x14b),
            Self::Up => (0x26, 0x148),
            Self::Right => (0x27, 0x14d),
            Self::Down => (0x28, 0x150),
        }
    }
}

/// Works one window. What it holds down is let go when it is dropped.
pub struct Hand(Grip<system::Desk>);

impl Hand {
    /// # Errors
    ///
    /// Fails when the window is gone, and on other systems than Windows.
    pub fn new(window: Window) -> Result<Self, WindowError> {
        Ok(Self(Grip::new(system::Desk::new(window)?, false)))
    }

    /// Also tells the plug-in's process before each input where the hand is, for
    /// the [`answers`](crate::answers) there.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_answers(window: Window) -> Result<Self, WindowError> {
        Ok(Self(Grip::new(system::Desk::new(window)?, true)))
    }

    /// Does it. That the plug-in took it is seen in the next picture only.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone, when nothing of the plug-in is where it is
    /// to be pressed or turned, and when Windows does not take the message:
    /// nothing may be sent to a program that runs with higher rights.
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

/// A message for one of the plug-in's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Post {
    /// One of Windows' own, with its two values.
    Own(u32, usize, isize),
    /// Where the hand is on the desktop.
    Mark(Mark, Spot),
}

/// What the hand needs of the desktop. The spots are the desktop's.
pub(crate) trait Desktop {
    /// The corner of the plug-in's part of the window. Fails when the window is
    /// gone.
    fn corner(&self) -> Result<Spot, WindowError>;

    /// The window that lies there: a menu of the plug-in, or the innermost one of
    /// those in its window.
    fn under(&self, spot: Spot) -> Option<u64>;

    /// The corner of one of these windows, while it is there.
    fn corner_of(&self, window: u64) -> Option<Spot>;

    /// The one of these windows that has the plug-in's keyboard.
    fn keyboard(&self) -> Option<u64>;

    fn post(&self, window: u64, post: Post) -> Result<(), WindowError>;
}

// Windows' numbers for its messages, and for the left button.
const KEY_DOWN: u32 = 0x100;
const KEY_UP: u32 = 0x101;
const CHARACTER: u32 = 0x102;
const MOVE: u32 = 0x200;
const BUTTON_DOWN: u32 = 0x201;
const BUTTON_UP: u32 = 0x202;
const WHEEL: u32 = 0x20a;
const LEAVE: u32 = 0x2a3;
const LEFT_BUTTON: usize = 1;

/// The hand itself, apart from Windows.
struct Grip<D: Desktop> {
    desktop: D,
    marks: bool,
    /// Holds the button down in the window it is in.
    holds: bool,
    /// The window it is in, and where on the desktop.
    at: Option<(u64, Spot)>,
    /// The window it pressed last.
    pressed: Option<u64>,
}

impl<D: Desktop> Grip<D> {
    fn new(desktop: D, marks: bool) -> Self {
        Self {
            desktop,
            marks,
            holds: false,
            at: None,
            pressed: None,
        }
    }

    fn act(&mut self, input: &Input) -> Result<(), WindowError> {
        let corner = self.desktop.corner()?;
        let on_desktop = |spot: &Spot| Spot {
            x: corner.x.saturating_add(spot.x),
            y: corner.y.saturating_add(spot.y),
        };
        match input {
            Input::Move(spot) => {
                let spot = on_desktop(spot);
                match self.reach(spot)? {
                    Some(window) => self.mouse(window, spot, &[MOVE]),
                    None => Ok(()),
                }
            }
            Input::Press(spot) => {
                let at = on_desktop(spot);
                // A second press without a release: the release was lost.
                self.let_go()?;
                let window = self.reach(at)?.ok_or(WindowError::Nothing(*spot))?;
                self.pressed = Some(window);
                self.mouse(window, at, &[MOVE, BUTTON_DOWN])
            }
            Input::Release(spot) => {
                if let Some(at) = &mut self.at {
                    at.1 = on_desktop(spot);
                }
                self.let_go()
            }
            Input::Wheel { at, turn } => {
                let spot = on_desktop(at);
                let window = self.reach(spot)?.ok_or(WindowError::Nothing(*at))?;
                let turn = usize::from(turn.cast_unsigned()) << 16;
                let held = if self.holds { LEFT_BUTTON } else { 0 };
                // Of all of these the wheel alone counts from the desktop's
                // corner.
                self.marked(window, &[Post::Own(WHEEL, turn + held, packed(spot))])
            }
            Input::Text(text) => {
                let posts: Vec<_> = text
                    .chars()
                    .filter(|character| !character.is_control())
                    .flat_map(|character| character.encode_utf16(&mut [0; 2]).to_vec())
                    .map(|unit| Post::Own(CHARACTER, usize::from(unit), 1))
                    .collect();
                let window = self.keyboard()?;
                self.marked(window, &posts)
            }
            Input::Key(key) => {
                let (code, place) = key.codes();
                let press = 1 + (place << 16);
                let release = press + (0b11 << 30);
                let window = self.keyboard()?;
                self.marked(
                    window,
                    &[
                        Post::Own(KEY_DOWN, code, press as isize),
                        Post::Own(KEY_UP, code, release as isize),
                    ],
                )
            }
        }
    }

    /// The window the hand is in when it goes there: the one it holds something
    /// in, wherever it goes, or else the one that lies there.
    fn reach(&mut self, spot: Spot) -> Result<Option<u64>, WindowError> {
        let before = self.at.map(|(window, _)| window);
        if self.holds {
            if before.is_some_and(|window| self.desktop.corner_of(window).is_some()) {
                self.at = before.map(|window| (window, spot));
                return Ok(before);
            }
            // The menu closed under the hand.
            self.holds = false;
        }
        let window = self.desktop.under(spot);
        // Windows tells a window that the pointer left it when the window asked
        // for that. The answers keep it from asking, so the hand tells it.
        if self.marks
            && window != before
            && let Some(before) = before
            && self.desktop.corner_of(before).is_some()
        {
            self.at = Some((before, spot));
            self.marked(before, &[Post::Own(LEAVE, 0, 0)])?;
        }
        self.at = window.map(|window| (window, spot));
        Ok(window)
    }

    fn let_go(&mut self) -> Result<(), WindowError> {
        let Some((window, spot)) = self.at.filter(|_| self.holds) else {
            return Ok(());
        };
        // The up comes right behind a move, as from a real mouse. JUCE takes a
        // pointer that is elsewhere for a move of its own; behind an up it does
        // no harm.
        let let_go = self.mouse(window, spot, &[MOVE, BUTTON_UP]);
        self.holds = false;
        let_go
    }

    /// Posts mouse messages for the place `spot` on the desktop.
    fn mouse(&mut self, window: u64, spot: Spot, kinds: &[u32]) -> Result<(), WindowError> {
        // A window that is gone needs nothing any more.
        let Some(corner) = self.desktop.corner_of(window) else {
            return Ok(());
        };
        let place = packed(Spot {
            x: spot.x.saturating_sub(corner.x),
            y: spot.y.saturating_sub(corner.y),
        });
        let mut posts = Vec::new();
        for &kind in kinds {
            match kind {
                BUTTON_DOWN => self.holds = true,
                BUTTON_UP => self.holds = false,
                _ => {}
            }
            let held = if self.holds { LEFT_BUTTON } else { 0 };
            posts.push(Post::Own(kind, held, place));
        }
        self.marked(window, &posts)
    }

    /// Posts them, between the marks when the plug-in's process wants to know.
    fn marked(&self, window: u64, posts: &[Post]) -> Result<(), WindowError> {
        let place = self.at.map(|(_, spot)| spot).filter(|_| self.marks);
        if let Some(spot) = place {
            self.desktop.post(window, Post::Mark(Mark::Here, spot))?;
        }
        for post in posts {
            self.desktop.post(window, *post)?;
        }
        if let Some(spot) = place {
            self.desktop.post(window, Post::Mark(Mark::Done, spot))?;
        }
        Ok(())
    }

    /// The window for the keyboard: the one the plug-in gave it to, or else the
    /// one pressed last. Many plug-ins take it by a press only.
    fn keyboard(&self) -> Result<u64, WindowError> {
        let pressed = || {
            self.pressed
                .filter(|window| self.desktop.corner_of(*window).is_some())
        };
        self.desktop
            .keyboard()
            .or_else(pressed)
            .ok_or(WindowError::NoField)
    }
}

impl<D: Desktop> Drop for Grip<D> {
    fn drop(&mut self) {
        // The window may be gone long since. Then nobody misses this.
        let _ = self.let_go();
        if self.marks
            && let Some((window, spot)) = self.at
        {
            let _ = self.desktop.post(window, Post::Mark(Mark::Away, spot));
            let _ = self.desktop.post(window, Post::Own(LEAVE, 0, 0));
        }
    }
}

/// A place in one value, as Windows packs it: 16 bits for each side.
pub(crate) fn packed(spot: Spot) -> isize {
    let side = |value: i32| u32::from((value as i16).cast_unsigned());
    ((side(spot.y) << 16) + side(spot.x)) as isize
}

/// The place in such a value.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn unpacked(value: isize) -> Spot {
    Spot {
        x: i32::from(value as i16),
        y: i32::from((value >> 16) as i16),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::Area;

    /// The plug-in's window with one field in it, and a menu that hangs out.
    const WINDOW: u64 = 1;
    const FIELD: u64 = 2;
    const MENU: u64 = 3;

    #[derive(Default)]
    struct State {
        gone: Cell<bool>,
        menu: Cell<bool>,
        keyboard: Cell<Option<u64>>,
        posted: RefCell<Vec<(u64, Post)>>,
    }

    #[derive(Clone, Default)]
    struct Fake(Rc<State>);

    impl Fake {
        fn area(window: u64) -> Area {
            let (left, top, width, height) = match window {
                WINDOW => (1000, 500, 300, 200),
                FIELD => (1100, 550, 100, 20),
                _ => (980, 560, 60, 80),
            };
            Area {
                left,
                top,
                width,
                height,
            }
        }

        fn there(&self, window: u64) -> bool {
            !self.0.gone.get() && (window != MENU || self.0.menu.get())
        }

        /// What was posted since the last look.
        fn posted(&self) -> Vec<(u64, Post)> {
            self.0.posted.take()
        }
    }

    impl Desktop for Fake {
        fn corner(&self) -> Result<Spot, WindowError> {
            self.corner_of(WINDOW).ok_or(WindowError::Gone)
        }

        fn under(&self, spot: Spot) -> Option<u64> {
            [MENU, FIELD, WINDOW]
                .into_iter()
                .find(|window| self.there(*window) && Self::area(*window).has(spot))
        }

        fn corner_of(&self, window: u64) -> Option<Spot> {
            let area = Self::area(window);
            self.there(window).then_some(Spot {
                x: area.left,
                y: area.top,
            })
        }

        fn keyboard(&self) -> Option<u64> {
            self.0.keyboard.get()
        }

        fn post(&self, window: u64, post: Post) -> Result<(), WindowError> {
            self.0.posted.borrow_mut().push((window, post));
            Ok(())
        }
    }

    fn at(x: i32, y: i32) -> Spot {
        Spot { x, y }
    }

    /// A mouse message with the button or without it.
    fn mouse(window: u64, kind: u32, held: bool, x: i32, y: i32) -> (u64, Post) {
        (window, Post::Own(kind, usize::from(held), packed(at(x, y))))
    }

    fn mark(window: u64, mark: Mark, x: i32, y: i32) -> (u64, Post) {
        (window, Post::Mark(mark, at(x, y)))
    }

    #[test]
    fn a_drag_stays_with_the_window_it_began_in() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), false);
        hand.act(&Input::Move(at(10, 10))).unwrap();
        hand.act(&Input::Press(at(105, 55))).unwrap();
        hand.act(&Input::Move(at(400, -10))).unwrap();
        hand.act(&Input::Release(at(110, 52))).unwrap();
        hand.act(&Input::Move(at(10, 10))).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                mouse(WINDOW, MOVE, false, 10, 10),
                mouse(FIELD, MOVE, false, 5, 5),
                mouse(FIELD, BUTTON_DOWN, true, 5, 5),
                mouse(FIELD, MOVE, true, 300, -60),
                mouse(FIELD, MOVE, true, 10, 2),
                mouse(FIELD, BUTTON_UP, false, 10, 2),
                mouse(WINDOW, MOVE, false, 10, 10),
            ]
        );
    }

    #[test]
    fn nothing_is_where_the_window_ends() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), false);
        assert_eq!(hand.act(&Input::Move(at(300, 0))), Ok(()));
        let error = hand.act(&Input::Press(at(300, 0))).unwrap_err();
        assert_eq!(error, WindowError::Nothing(at(300, 0)));
        assert!(error.to_string().contains("at 300, 0"), "{error}");
        let turn = Input::Wheel {
            at: at(-1, 0),
            turn: NOTCH,
        };
        assert_eq!(hand.act(&turn), Err(WindowError::Nothing(at(-1, 0))));
        hand.act(&Input::Release(at(5, 5))).unwrap();
        drop(hand);
        assert_eq!(desktop.posted(), [], "nothing was held");
    }

    #[test]
    fn a_menu_lies_above_the_window_and_may_close_under_the_hand() {
        let desktop = Fake::default();
        desktop.0.menu.set(true);
        let mut hand = Grip::new(desktop.clone(), false);
        hand.act(&Input::Press(at(-10, 70))).unwrap();
        desktop.0.menu.set(false);
        hand.act(&Input::Move(at(15, 75))).unwrap();
        hand.act(&Input::Release(at(15, 75))).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                mouse(MENU, MOVE, false, 10, 10),
                mouse(MENU, BUTTON_DOWN, true, 10, 10),
                mouse(WINDOW, MOVE, false, 15, 75),
            ]
        );
        desktop.0.menu.set(true);
        hand.act(&Input::Press(at(-10, 70))).unwrap();
        desktop.0.menu.set(false);
        hand.act(&Input::Release(at(-10, 70))).unwrap();
        hand.act(&Input::Release(at(-10, 70))).unwrap();
        assert_eq!(desktop.posted().len(), 2, "there was nothing to let go");
    }

    #[test]
    fn a_wheel_counts_from_the_corner_of_the_desktop() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), false);
        let spot = at(20, 30);
        hand.act(&Input::Wheel {
            at: spot,
            turn: -2 * NOTCH,
        })
        .unwrap();
        hand.act(&Input::Press(spot)).unwrap();
        hand.act(&Input::Wheel {
            at: spot,
            turn: NOTCH,
        })
        .unwrap();
        let place = packed(at(1020, 530));
        let posted = desktop.posted();
        assert_eq!(posted[0], (WINDOW, Post::Own(WHEEL, 0xff10_0000, place)));
        assert_eq!(posted[3], (WINDOW, Post::Own(WHEEL, 0x0078_0001, place)));
    }

    #[test]
    fn text_and_keys_go_where_the_plug_in_has_its_keyboard() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), false);
        let text = Input::Text("-3\n\u{1d11e}".into());
        assert_eq!(hand.act(&text), Err(WindowError::NoField));
        let enter = Input::Key(Key::Enter);
        assert_eq!(hand.act(&enter), Err(WindowError::NoField));

        hand.act(&Input::Press(at(105, 55))).unwrap();
        desktop.posted();
        hand.act(&text).unwrap();
        let characters: Vec<_> = [0x2d, 0x33, 0xd834, 0xdd1e]
            .map(|unit| (FIELD, Post::Own(CHARACTER, unit, 1)))
            .into();
        assert_eq!(desktop.posted(), characters);

        desktop.0.keyboard.set(Some(WINDOW));
        hand.act(&enter).unwrap();
        hand.act(&Input::Key(Key::Up)).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                (WINDOW, Post::Own(KEY_DOWN, 0x0d, 0x001c_0001)),
                (WINDOW, Post::Own(KEY_UP, 0x0d, 0xc01c_0001)),
                (WINDOW, Post::Own(KEY_DOWN, 0x26, 0x0148_0001)),
                (WINDOW, Post::Own(KEY_UP, 0x26, 0xc148_0001)),
            ]
        );
    }

    #[test]
    fn a_field_that_closed_gets_no_text() {
        let desktop = Fake::default();
        desktop.0.menu.set(true);
        let mut hand = Grip::new(desktop.clone(), false);
        hand.act(&Input::Press(at(-10, 70))).unwrap();
        desktop.0.menu.set(false);
        let text = Input::Text("1".into());
        assert_eq!(hand.act(&text), Err(WindowError::NoField));
    }

    #[test]
    fn every_key_has_its_code_and_its_place() {
        let codes = [
            (Key::Enter, 0x0d, 0x01c),
            (Key::Escape, 0x1b, 0x001),
            (Key::Backspace, 0x08, 0x00e),
            (Key::Left, 0x25, 0x14b),
            (Key::Up, 0x26, 0x148),
            (Key::Right, 0x27, 0x14d),
            (Key::Down, 0x28, 0x150),
        ];
        for (key, code, place) in codes {
            assert_eq!(key.codes(), (code, place), "{key:?}");
        }
    }

    #[test]
    fn what_is_held_is_let_go() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), false);
        hand.act(&Input::Press(at(5, 5))).unwrap();
        hand.act(&Input::Press(at(6, 6))).unwrap();
        assert_eq!(
            desktop.posted()[2..],
            [
                mouse(WINDOW, MOVE, true, 5, 5),
                mouse(WINDOW, BUTTON_UP, false, 5, 5),
                mouse(WINDOW, MOVE, false, 6, 6),
                mouse(WINDOW, BUTTON_DOWN, true, 6, 6),
            ]
        );
        drop(hand);
        assert_eq!(
            desktop.posted(),
            [
                mouse(WINDOW, MOVE, true, 6, 6),
                mouse(WINDOW, BUTTON_UP, false, 6, 6),
            ]
        );
    }

    #[test]
    fn a_window_that_is_gone_is_said() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), true);
        hand.act(&Input::Press(at(5, 5))).unwrap();
        desktop.posted();
        desktop.0.gone.set(true);
        assert_eq!(hand.act(&Input::Move(at(5, 5))), Err(WindowError::Gone));
        assert_eq!(desktop.posted(), []);
    }

    #[test]
    fn the_marks_say_where_the_hand_is() {
        let desktop = Fake::default();
        let mut hand = Grip::new(desktop.clone(), true);
        hand.act(&Input::Move(at(10, 10))).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                mark(WINDOW, Mark::Here, 1010, 510),
                mouse(WINDOW, MOVE, false, 10, 10),
                mark(WINDOW, Mark::Done, 1010, 510),
            ]
        );
        hand.act(&Input::Press(at(105, 55))).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                mark(WINDOW, Mark::Here, 1105, 555),
                (WINDOW, Post::Own(LEAVE, 0, 0)),
                mark(WINDOW, Mark::Done, 1105, 555),
                mark(FIELD, Mark::Here, 1105, 555),
                mouse(FIELD, MOVE, false, 5, 5),
                mouse(FIELD, BUTTON_DOWN, true, 5, 5),
                mark(FIELD, Mark::Done, 1105, 555),
            ]
        );
        hand.act(&Input::Key(Key::Escape)).unwrap();
        let keys = desktop.posted();
        assert_eq!(keys[0], mark(FIELD, Mark::Here, 1105, 555));
        assert_eq!(keys[3], mark(FIELD, Mark::Done, 1105, 555));

        drop(hand);
        let end = desktop.posted();
        assert_eq!(
            end[..2],
            [
                mark(FIELD, Mark::Here, 1105, 555),
                mouse(FIELD, MOVE, true, 5, 5),
            ]
        );
        assert_eq!(
            end[4..],
            [
                mark(FIELD, Mark::Away, 1105, 555),
                (FIELD, Post::Own(LEAVE, 0, 0)),
            ]
        );
    }

    #[test]
    fn the_hand_leaves_the_window_for_nothing_but_no_window_twice() {
        let desktop = Fake::default();
        desktop.0.menu.set(true);
        let mut hand = Grip::new(desktop.clone(), true);
        hand.act(&Input::Move(at(-10, 70))).unwrap();
        desktop.0.menu.set(false);
        desktop.posted();
        hand.act(&Input::Move(at(-10, 70))).unwrap();
        assert_eq!(desktop.posted(), [], "the menu is gone");
        hand.act(&Input::Move(at(10, 70))).unwrap();
        desktop.posted();
        hand.act(&Input::Move(at(-10, 70))).unwrap();
        hand.act(&Input::Move(at(-11, 70))).unwrap();
        assert_eq!(
            desktop.posted(),
            [
                mark(WINDOW, Mark::Here, 990, 570),
                (WINDOW, Post::Own(LEAVE, 0, 0)),
                mark(WINDOW, Mark::Done, 990, 570),
            ]
        );
    }

    #[test]
    fn a_place_is_packed_as_windows_does_it() {
        assert_eq!(packed(at(0x1234, 0x0567)), 0x0567_1234);
        assert_eq!(packed(at(-1, 2)), 0x0002_ffff);
        for spot in [at(-1, 2), at(3, -4), at(-32768, 32767), at(0, 0)] {
            assert_eq!(unpacked(packed(spot)), spot);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_have_no_hand() {
        let window = Window {
            handle: 1,
            process: 1,
        };
        assert_eq!(Hand::new(window).err(), Some(WindowError::System));
        assert_eq!(Hand::with_answers(window).err(), Some(WindowError::System));
        assert_eq!(window.menus(), Err(WindowError::System));
        assert_eq!(window.to_the_back(), Err(WindowError::System));
        assert_eq!(window.worked_here(), Err(WindowError::System));
    }
}
