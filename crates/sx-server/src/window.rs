//! The windows of plug-ins in the page. The engine opens a window behind
//! everything else on the computer; its pictures are taken here, away from the
//! sound, and here is the hand that works it. A window is open as long as
//! somebody looks at it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sx_proto::{Command, Ended, InsertId, Missed, ToWindow, WindowKey};
use sx_window::{Hand, Input, Key, NOTCH, Picture, Pictures, Settings, Spot, Window, WindowError};
use tokio::sync::watch;
use tokio::task::spawn_blocking;

use crate::engine::Engine;
use crate::lock;

/// Which plug-in of which chain.
#[derive(Clone, Debug, PartialEq)]
pub struct Of {
    pub insert: InsertId,
    pub plugin: usize,
}

impl Of {
    fn ask(&self, open: bool) -> Command {
        Command::Window {
            insert: self.insert.clone(),
            plugin: self.plugin,
            open,
        }
    }
}

/// How the window looks.
#[derive(Clone, Default)]
pub enum Look {
    /// Its first picture is not there yet.
    #[default]
    Coming,
    Now(Arc<Picture>),
    /// There are no more pictures.
    Ended,
}

/// Who holds something in a window. It has one hand for all who look at it:
/// until that one lets go, nobody else moves it.
#[derive(Default)]
struct Holder(Option<u64>);

impl Holder {
    /// Whether `who` may do this now.
    fn lets(&mut self, who: u64, input: &Input) -> bool {
        if self.0.is_some_and(|holder| holder != who) {
            return false;
        }
        match input {
            Input::Press(_) => self.0 = Some(who),
            Input::Release(_) => self.0 = None,
            _ => {}
        }
        true
    }

    /// `who` goes. Whether they held something.
    fn leaves(&mut self, who: u64) -> bool {
        self.0.take_if(|holder| *holder == who).is_some()
    }
}

/// A window with its pictures and its hand, for everyone who looks at it.
struct Shown {
    look: watch::Receiver<Look>,
    hand: Mutex<(Hand, Holder)>,
    _pictures: Pictures,
}

impl Shown {
    fn start(window: Window) -> Result<Self, WindowError> {
        let hand = Hand::with_answers(window)?;
        let (tell, look) = watch::channel(Look::Coming);
        let pictures = Pictures::start(window, Settings::default(), move |picture| {
            tell.send_replace(match picture {
                Ok(picture) => Look::Now(Arc::new(picture)),
                Err(error) => {
                    tracing::warn!(%error, "no more pictures of a plug-in's window");
                    Look::Ended
                }
            });
        })?;
        Ok(Self {
            look,
            hand: Mutex::new((hand, Holder::default())),
            _pictures: pictures,
        })
    }

    fn has_ended(&self) -> bool {
        matches!(*self.look.borrow(), Look::Ended)
    }

    fn act(&self, who: u64, input: &Input) -> Result<Option<Missed>, Ended> {
        let (hand, holder) = &mut *lock(&self.hand);
        if !holder.lets(who, input) {
            // A pointer that only passes wanted nothing.
            let passes = matches!(input, Input::Move(_) | Input::Release(_));
            return Ok((!passes).then_some(Missed::Held));
        }
        match hand.act(input) {
            Ok(()) => Ok(None),
            Err(WindowError::Nothing(_)) => Ok(Some(Missed::Nothing)),
            Err(WindowError::NoField) => Ok(Some(Missed::NoField)),
            Err(error) => {
                tracing::warn!(%error, "a plug-in's window cannot be worked any more");
                Err(Ended::Gone)
            }
        }
    }

    /// `who` goes, and what they held is let go.
    fn leaves(&self, who: u64) {
        let (hand, holder) = &mut *lock(&self.hand);
        if holder.leaves(who)
            && let Err(error) = hand.let_go()
        {
            tracing::warn!(%error, "a plug-in's window is not let go");
        }
    }
}

/// One page's look at a window.
pub struct View {
    shown: Arc<Shown>,
    /// Which page it is, among those that look.
    who: u64,
}

impl View {
    pub fn look(&self) -> watch::Receiver<Look> {
        self.shown.look.clone()
    }

    /// Does what somebody did in the page, and says why not when it cannot be
    /// done.
    ///
    /// # Errors
    ///
    /// Fails when the window cannot be worked any more.
    pub fn act(&self, input: &Input) -> Result<Option<Missed>, Ended> {
        self.shown.act(self.who, input)
    }
}

struct Open<S> {
    of: Of,
    shown: Arc<S>,
    /// So many look at it.
    by: usize,
}

/// Which windows are open, and how many look at each.
struct Table<S>(Vec<Open<S>>);

impl<S> Table<S> {
    /// One more looks at the window, if there is one that is good for it.
    fn join(&mut self, of: &Of, is_good: impl Fn(&S) -> bool) -> Option<Arc<S>> {
        let mut all = self.0.iter_mut();
        let there = all.find(|it| it.of == *of && is_good(&it.shown))?;
        there.by += 1;
        Some(Arc::clone(&there.shown))
    }

    /// The first one looks at it.
    fn begin(&mut self, of: &Of, shown: &Arc<S>) {
        self.0.push(Open {
            of: of.clone(),
            shown: Arc::clone(shown),
            by: 1,
        });
    }

    /// One less looks at it. Which window is to be closed now: not while others
    /// look at it, and not when it was opened again after this one ended.
    fn leave(&mut self, shown: &Arc<S>) -> Option<Of> {
        let nth = self.0.iter().position(|it| Arc::ptr_eq(&it.shown, shown))?;
        self.0[nth].by -= 1;
        if self.0[nth].by > 0 {
            return None;
        }
        let of = self.0.swap_remove(nth).of;
        (!self.0.iter().any(|it| it.of == of)).then_some(of)
    }
}

/// All windows that are looked at.
pub struct Windows {
    engine: Arc<Engine>,
    /// Held while a window is opened or closed, so that neither overtakes the
    /// other.
    open: tokio::sync::Mutex<Table<Shown>>,
    /// So many looked at a window so far.
    views: AtomicU64,
}

impl Windows {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            open: tokio::sync::Mutex::new(Table(Vec::new())),
            views: AtomicU64::default(),
        }
    }

    /// Opens the window for `who`, or lets them look too. [`leave`](Self::leave)
    /// is owed for it.
    ///
    /// # Errors
    ///
    /// Fails when there is no window to see.
    pub async fn show(&self, who: &str, of: &Of) -> Result<View, Ended> {
        let mut open = self.open.lock().await;
        let view = |shown| View {
            shown,
            who: self.views.fetch_add(1, Ordering::Relaxed),
        };
        if let Some(shown) = open.join(of, |shown| !shown.has_ended()) {
            return Ok(view(shown));
        }
        let shown = match self.begin(who, of).await {
            Ok(shown) => Arc::new(shown),
            Err(why) => {
                // Also when the answer only came too late: it may still open.
                self.close(who, of).await;
                return Err(why);
            }
        };
        open.begin(of, &shown);
        Ok(view(shown))
    }

    async fn begin(&self, who: &str, of: &Of) -> Result<Shown, Ended> {
        if let Err(error) = self.engine.ask(who, of.ask(true)).await {
            tracing::warn!(who, ?of, error, "a plug-in's window does not open");
            return Err(Ended::NotOpened);
        }
        // An older engine opened it, as it always did, and says nothing of it.
        let window = self.window(of).ok_or(Ended::Older)?;
        let shown = spawn_blocking(move || Shown::start(window)).await;
        let why = match shown {
            Ok(Ok(shown)) => return Ok(shown),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        tracing::warn!(who, ?of, why, "a plug-in's window cannot be shown");
        Err(Ended::NotOpened)
    }

    /// Where the engine says the window is.
    fn window(&self, of: &Of) -> Option<Window> {
        let status = self.engine.told().status?;
        let chain = status.chains.iter().find(|it| it.insert == of.insert)?;
        let window = chain.window.filter(|it| it.plugin == of.plugin)?;
        Some(Window {
            handle: window.handle,
            process: window.process,
        })
    }

    async fn close(&self, who: &str, of: &Of) {
        if let Err(error) = self.engine.ask(who, of.ask(false)).await {
            tracing::warn!(who, ?of, error, "a plug-in's window stays open");
        }
    }

    /// The page of `who` does not look at it any more.
    pub async fn leave(&self, who: &str, view: View) {
        let shown = view.shown;
        shown.leaves(view.who);
        let mut open = self.open.lock().await;
        if let Some(of) = open.leave(&shown) {
            self.close(who, &of).await;
        }
        drop(open);
        // The last one waits for the picture that is just being taken.
        let end = spawn_blocking(move || drop(shown));
        if end.await.is_err() {
            tracing::error!(who, "the end of a window's pictures broke");
        }
    }
}

/// What the hand is to do for a message of the page; nothing for the others.
pub fn input(said: &ToWindow) -> Option<Input> {
    let at = |x: &i32, y: &i32| Spot { x: *x, y: *y };
    Some(match said {
        ToWindow::Show { .. } | ToWindow::Seen { .. } => return None,
        ToWindow::Move { x, y } => Input::Move(at(x, y)),
        ToWindow::Press { x, y } => Input::Press(at(x, y)),
        ToWindow::Release { x, y } => Input::Release(at(x, y)),
        ToWindow::Wheel { x, y, notches } => Input::Wheel {
            at: at(x, y),
            // Out of the range it stays at the end of it.
            turn: (notches * f64::from(NOTCH)).round() as i16,
        },
        ToWindow::Text { text } => Input::Text(text.clone()),
        ToWindow::Key { key } => Input::Key(match key {
            WindowKey::Enter => Key::Enter,
            WindowKey::Escape => Key::Escape,
            WindowKey::Backspace => Key::Backspace,
            WindowKey::Left => Key::Left,
            WindowKey::Up => Key::Up,
            WindowKey::Right => Key::Right,
            WindowKey::Down => Key::Down,
        }),
    })
}

#[cfg(test)]
mod tests {
    use sx_proto::Place;

    use super::*;

    const HERE: Spot = Spot { x: 3, y: 4 };

    #[test]
    fn whoever_holds_something_has_the_hand_alone() {
        let mut holder = Holder::default();
        assert!(holder.lets(1, &Input::Move(HERE)) && holder.lets(2, &Input::Move(HERE)));
        assert!(holder.lets(1, &Input::Press(HERE)));
        for input in [
            Input::Move(HERE),
            Input::Press(HERE),
            Input::Release(HERE),
            Input::Text("1".into()),
        ] {
            assert!(!holder.lets(2, &input), "{input:?}");
        }
        assert!(!holder.leaves(2), "it held nothing");
        assert!(holder.lets(1, &Input::Move(HERE)));
        assert!(holder.lets(1, &Input::Release(HERE)));
        assert!(holder.lets(2, &Input::Press(HERE)));
        // Gone with the finger still on it.
        assert!(holder.leaves(2));
        assert!(!holder.leaves(2));
        assert!(holder.lets(1, &Input::Press(HERE)));
    }

    #[test]
    fn a_window_is_closed_after_the_last_one_who_looks() {
        let of = |plugin| Of {
            insert: InsertId {
                at: Place::Strip("one".into()),
                nth: 0,
            },
            plugin,
        };
        let mut table = Table(Vec::new());
        let good = |ended: &AtomicU64| ended.load(Ordering::Relaxed) == 0;
        assert!(table.join(&of(0), good).is_none());
        let first = Arc::new(AtomicU64::new(0));
        table.begin(&of(0), &first);
        assert!(table.join(&of(1), good).is_none(), "another plug-in");
        assert!(Arc::ptr_eq(&table.join(&of(0), good).unwrap(), &first));
        assert_eq!(table.leave(&first), None, "one still looks");

        // Its pictures end, and the next one who looks opens it again.
        first.store(1, Ordering::Relaxed);
        assert!(table.join(&of(0), good).is_none());
        let second = Arc::new(AtomicU64::new(0));
        table.begin(&of(0), &second);
        assert_eq!(table.leave(&first), None, "it is open again");
        assert_eq!(table.leave(&second), Some(of(0)));
        assert_eq!(table.leave(&second), None);
    }

    #[test]
    fn what_a_page_says_is_what_the_hand_does() {
        let (x, y) = (3, 4);
        assert_eq!(input(&ToWindow::Seen { picture: 1 }), None);
        assert_eq!(input(&ToWindow::Move { x, y }), Some(Input::Move(HERE)));
        assert_eq!(input(&ToWindow::Press { x, y }), Some(Input::Press(HERE)));
        let release = input(&ToWindow::Release { x, y });
        assert_eq!(release, Some(Input::Release(HERE)));
        for (notches, turn) in [(1.0, 120), (-0.5, -60), (1e9, i16::MAX)] {
            let expected = Input::Wheel { at: HERE, turn };
            assert_eq!(input(&ToWindow::Wheel { x, y, notches }), Some(expected));
        }
        let text = String::from("-3");
        let said = ToWindow::Text { text: text.clone() };
        assert_eq!(input(&said), Some(Input::Text(text)));
        for (key, expected) in [
            (WindowKey::Enter, Key::Enter),
            (WindowKey::Escape, Key::Escape),
            (WindowKey::Backspace, Key::Backspace),
            (WindowKey::Left, Key::Left),
            (WindowKey::Up, Key::Up),
            (WindowKey::Right, Key::Right),
            (WindowKey::Down, Key::Down),
        ] {
            assert_eq!(input(&ToWindow::Key { key }), Some(Input::Key(expected)));
        }
    }
}
