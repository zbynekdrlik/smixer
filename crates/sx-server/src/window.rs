//! The windows of plug-ins in the page. The engine opens a window behind
//! everything else on the computer; its pictures are taken here, away from the
//! sound, and here is the hand that works it. A window is open as long as
//! somebody looks at it.

use std::sync::{Arc, Mutex};

use sx_proto::{Command, InsertId, ToWindow, WindowKey};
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
    /// There are no more pictures, and why.
    Ended(String),
}

/// A window with its pictures and its hand, for everyone who looks at it.
pub struct Shown {
    look: watch::Receiver<Look>,
    hand: Mutex<Hand>,
    _pictures: Pictures,
}

impl Shown {
    fn start(window: Window) -> Result<Self, WindowError> {
        // Behind the others: whoever sits at the computer is not disturbed.
        window.to_the_back()?;
        let hand = Hand::with_answers(window)?;
        let (tell, look) = watch::channel(Look::Coming);
        let pictures = Pictures::start(window, Settings::default(), move |picture| {
            tell.send_replace(match picture {
                Ok(picture) => Look::Now(Arc::new(picture)),
                Err(error) => Look::Ended(error.to_string()),
            });
        })?;
        Ok(Self {
            look,
            hand: Mutex::new(hand),
            _pictures: pictures,
        })
    }

    pub fn look(&self) -> watch::Receiver<Look> {
        self.look.clone()
    }

    fn has_ended(&self) -> bool {
        matches!(*self.look.borrow(), Look::Ended(_))
    }

    /// Does what somebody did in the page. False: nothing was there for it.
    pub fn act(&self, input: &Input) -> Result<(), WindowError> {
        lock(&self.hand).act(input)
    }
}

struct Open {
    of: Of,
    shown: Arc<Shown>,
    /// So many look at it.
    by: usize,
}

/// All windows that are looked at.
pub struct Windows {
    engine: Arc<Engine>,
    /// Held while a window is opened or closed, so that neither overtakes the
    /// other.
    open: tokio::sync::Mutex<Vec<Open>>,
}

impl Windows {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            open: tokio::sync::Mutex::default(),
        }
    }

    /// Opens the window for `who`, or lets them look too. [`leave`](Self::leave)
    /// is owed for it.
    pub async fn show(&self, who: &str, of: &Of) -> Result<Arc<Shown>, String> {
        let mut open = self.open.lock().await;
        let there = open.iter_mut().find(|it| it.of == *of);
        if let Some(there) = there.filter(|it| !it.shown.has_ended()) {
            there.by += 1;
            return Ok(Arc::clone(&there.shown));
        }
        self.engine.ask(who, of.ask(true)).await?;
        let shown = match self.window(of) {
            Some(window) => spawn_blocking(move || Shown::start(window))
                .await
                .map_err(|error| error.to_string())
                .and_then(|shown| shown.map_err(|error| error.to_string())),
            // It opened the window, as it always did, and says nothing of it.
            None => Err("the engine that runs is older than this page: change it in ENGINE".into()),
        };
        let shown = match shown {
            Ok(shown) => Arc::new(shown),
            Err(why) => {
                self.close(who, of).await;
                return Err(why);
            }
        };
        open.push(Open {
            of: of.clone(),
            shown: Arc::clone(&shown),
            by: 1,
        });
        Ok(shown)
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

    /// `who` does not look at it any more.
    pub async fn leave(&self, who: &str, shown: Arc<Shown>) {
        let mut open = self.open.lock().await;
        let Some(nth) = open.iter().position(|it| Arc::ptr_eq(&it.shown, &shown)) else {
            return;
        };
        open[nth].by -= 1;
        if open[nth].by > 0 {
            return;
        }
        let last = open.swap_remove(nth);
        // One that ended may be open again for somebody else.
        if !open.iter().any(|it| it.of == last.of) {
            self.close(who, &last.of).await;
        }
        drop(open);
        // It waits for the picture that is just being taken.
        let end = spawn_blocking(move || drop((shown, last)));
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
