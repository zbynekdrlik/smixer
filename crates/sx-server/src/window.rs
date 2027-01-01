//! The windows of plug-ins in the page. The engine opens a window behind
//! everything else on the computer; its pictures are taken here, away from the
//! sound, and here is the hand that works it. A window is open as long as
//! somebody looks at it; for a small picture of it, only until that is taken.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use astack_window::{
    Hand, Input, Key, NOTCH, Picture, Pictures, Settings, Spot, Window, WindowError,
};
use sx_proto::{Command, Ended, InsertId, Missed, ToWindow, WindowKey};
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::engine::Engine;
use crate::lock;
use crate::stills::{self, Changes, Mark, Stills};

/// Which plug-in of which chain.
#[derive(Clone, Debug, PartialEq)]
pub struct Of {
    pub insert: InsertId,
    pub plugin: usize,
}

/// How the engine is asked for a window.
#[derive(Clone, Copy, Debug)]
enum How {
    Looks,
    Works,
    Closed,
}

impl Of {
    fn ask(&self, how: How) -> Command {
        Command::Window {
            insert: self.insert.clone(),
            plugin: self.plugin,
            open: !matches!(how, How::Closed),
            looks: matches!(how, How::Looks),
        }
    }
}

/// A press that has to wait longer is dropped. The engine is busy for longer when
/// it loads plug-ins or reads their settings.
const SOON: Duration = Duration::from_secs(1);

/// So many pictures a second are enough where it is only shown small.
const SMALL: u32 = 1;

/// How the window looks.
#[derive(Clone, Default)]
pub enum Look {
    /// Its first picture is not there yet.
    #[default]
    Coming,
    Now(Arc<Picture>),
    /// There are no more pictures.
    Ended(Ended),
}

/// What a page is told when a window cannot be shown or worked any more.
fn ended(error: &WindowError) -> Ended {
    match error {
        WindowError::NoPicture(_) | WindowError::Minimised => Ended::NoPicture,
        _ => Ended::Gone,
    }
}

/// Who holds something in a window. It has one hand for all who look at it:
/// until that one lets go, nobody else moves it.
#[derive(Default)]
struct Holder(Option<u64>);

impl Holder {
    /// Whether `who` may do something now.
    fn lets(&self, who: u64) -> bool {
        self.0.is_none_or(|holder| holder == who)
    }

    /// Has `hand` do it for `who`, and says why not when it cannot be done.
    fn act(
        &mut self,
        who: u64,
        input: &Input,
        hand: impl FnOnce(&Input) -> Result<(), WindowError>,
    ) -> Result<Option<Missed>, Ended> {
        if !self.lets(who) {
            // A pointer that only passes wanted nothing.
            let passes = matches!(input, Input::Move(_) | Input::Release(_));
            return Ok((!passes).then_some(Missed::Held));
        }
        match hand(input) {
            Ok(()) => {
                self.did(who, input);
                Ok(None)
            }
            Err(WindowError::Nothing(_)) => Ok(Some(Missed::Nothing)),
            Err(WindowError::NoField) => Ok(Some(Missed::NoField)),
            Err(WindowError::Held) => Ok(Some(Missed::Held)),
            Err(WindowError::NoKey(_)) => Ok(Some(Missed::NoKey)),
            Err(error) => {
                tracing::warn!(%error, "a plug-in's window cannot be worked any more");
                Err(ended(&error))
            }
        }
    }

    /// `who` did it.
    fn did(&mut self, who: u64, input: &Input) {
        match input {
            Input::Press(_) => self.0 = Some(who),
            Input::Release(_) => self.0 = None,
            _ => {}
        }
    }

    /// `who` goes. Whether they held something.
    fn leaves(&mut self, who: u64) -> bool {
        self.0.take_if(|holder| *holder == who).is_some()
    }
}

/// A window with its pictures and its hand, for everyone who looks at it.
struct Shown {
    /// What its pictures show; nothing: the plug-in did not run any more.
    mark: Option<Mark>,
    since: Instant,
    look: watch::Receiver<Look>,
    hand: Mutex<(Hand, Holder)>,
    /// Another window takes its place.
    is_replaced: AtomicBool,
    pictures: Pictures,
}

impl Shown {
    fn start(window: Window, mark: Option<Mark>) -> Result<Self, WindowError> {
        let hand = Hand::with_answers(window)?;
        let (tell, look) = watch::channel(Look::Coming);
        let pictures = Pictures::start(window, Settings::default(), move |picture| {
            tell.send_replace(match picture {
                Ok(picture) => Look::Now(Arc::new(picture)),
                Err(error) => {
                    tracing::warn!(%error, "no more pictures of a plug-in's window");
                    Look::Ended(ended(&error))
                }
            });
        })?;
        Ok(Self {
            mark,
            since: Instant::now(),
            look,
            hand: Mutex::new((hand, Holder::default())),
            is_replaced: AtomicBool::new(false),
            pictures,
        })
    }

    /// Has the pictures come as often as those need who look at it: all of them
    /// have it small, or not.
    fn pace(&self, is_small: bool) {
        let settings = Settings::default();
        let per_second = if is_small { SMALL } else { settings.per_second };
        self.pictures.at_most(per_second);
    }

    /// Does what `who` did in the page, and says why not when it cannot be done.
    ///
    /// # Errors
    ///
    /// Fails when the window cannot be worked any more.
    fn act(&self, who: u64, input: &Input) -> Result<Option<Missed>, Ended> {
        let (hand, holder) = &mut *lock(&self.hand);
        holder.act(who, input, |input| hand.act(input))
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
    /// The engine knows that this page works in it.
    works: AtomicBool,
}

impl View {
    pub fn look(&self) -> watch::Receiver<Look> {
        self.shown.look.clone()
    }

    /// Why it ended, when nothing more is known of it than `why`.
    pub fn why(&self, why: Ended) -> Ended {
        if self.shown.is_replaced.load(Ordering::Relaxed) {
            Ended::Other
        } else {
            why
        }
    }
}

/// Whether somebody who comes now can look at it too.
fn is_good(look: &Look, is_replaced: bool) -> bool {
    !is_replaced && !matches!(look, Look::Ended(_))
}

/// One who looks at a window.
#[derive(Clone, Copy)]
struct Viewer {
    who: u64,
    is_small: bool,
    /// They have done something in it.
    works: bool,
}

struct Open<S> {
    of: Of,
    shown: Arc<S>,
    by: Vec<Viewer>,
}

impl<S> Open<S> {
    fn is_small(&self) -> bool {
        self.by.iter().all(|viewer| viewer.is_small)
    }

    fn is_worked(&self) -> bool {
        self.by.iter().any(|viewer| viewer.works)
    }
}

/// What the engine has to know when somebody does not look any more.
#[derive(Debug, PartialEq)]
enum Left {
    /// Nobody looks at this window any more.
    Closed(Of),
    /// Somebody looks, but nobody works in it any more.
    Rests(Of),
    Nothing,
}

/// Which windows are open, and who looks at each.
struct Table<S>(Vec<Open<S>>);

impl<S> Table<S> {
    /// One more looks at the window, if there is one that is good for it.
    fn join(&mut self, of: &Of, by: Viewer, is_good: impl Fn(&S) -> bool) -> Option<&Open<S>> {
        let mut all = self.0.iter_mut();
        let there = all.find(|it| it.of == *of && is_good(&it.shown))?;
        there.by.push(by);
        Some(there)
    }

    /// The windows of the other plug-ins of its chain.
    fn beside(&self, of: &Of) -> impl Iterator<Item = &S> {
        let is_beside = |it: &&Open<S>| it.of.insert == of.insert && it.of.plugin != of.plugin;
        self.0.iter().filter(is_beside).map(|it| &*it.shown)
    }

    /// The other windows that are open only for a small picture.
    fn small(&self, but: &Of) -> impl Iterator<Item = &Open<S>> {
        self.0.iter().filter(|it| it.of != *but && it.is_small())
    }

    /// Whether somebody who only wants a small picture has to wait: a window is
    /// open, and that is enough.
    fn is_busy(&self, is_good: impl Fn(&S) -> bool) -> bool {
        self.0.iter().any(|it| is_good(&it.shown))
    }

    /// The first one looks at it.
    fn begin(&mut self, of: &Of, shown: &Arc<S>, by: Viewer) {
        self.0.push(Open {
            of: of.clone(),
            shown: Arc::clone(shown),
            by: vec![by],
        });
    }

    fn place(&self, shown: &Arc<S>) -> Option<usize> {
        self.0.iter().position(|it| Arc::ptr_eq(&it.shown, shown))
    }

    /// `who` does something in it. Which window it is, if they are the first.
    fn works(&mut self, shown: &Arc<S>, who: u64) -> Option<Of> {
        let nth = self.place(shown)?;
        let it = &mut self.0[nth];
        let is_first = !it.is_worked();
        it.by.iter_mut().find(|viewer| viewer.who == who)?.works = true;
        is_first.then(|| it.of.clone())
    }

    /// They could not after all.
    fn rests(&mut self, shown: &Arc<S>, who: u64) {
        if let Some(nth) = self.place(shown) {
            let mut by = self.0[nth].by.iter_mut();
            if let Some(viewer) = by.find(|viewer| viewer.who == who) {
                viewer.works = false;
            }
        }
    }

    /// `who` looks at it no more. It is not closed while others look at it, and
    /// not when it was opened again after this one ended.
    fn leave(&mut self, shown: &Arc<S>, who: u64) -> Left {
        let Some(nth) = self.place(shown) else {
            return Left::Nothing;
        };
        let it = &mut self.0[nth];
        let was_worked = it.is_worked();
        it.by.retain(|viewer| viewer.who != who);
        if !it.by.is_empty() {
            return match was_worked && !it.is_worked() {
                true => Left::Rests(it.of.clone()),
                false => Left::Nothing,
            };
        }
        let of = self.0.swap_remove(nth).of;
        match self.0.iter().any(|it| it.of == of) {
            true => Left::Nothing,
            false => Left::Closed(of),
        }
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
    stills: Stills,
}

impl Windows {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            open: tokio::sync::Mutex::new(Table(Vec::new())),
            views: AtomicU64::default(),
            stills: Stills::default(),
        }
    }

    /// Whether there may be other small pictures than before.
    pub fn changes(&self) -> Changes {
        self.stills.listen()
    }

    /// The small picture of a window as it would be now, or that there is none
    /// yet; nothing while there is no window to open.
    pub fn small(&self, of: &Of) -> Option<Option<Arc<Picture>>> {
        let mark = self.engine.look(|told| Mark::new(told, of))?;
        Some(self.stills.kept(of, &mark))
    }

    /// Takes the picture of a window that is open anyway, once it is drawn.
    pub fn keep(&self, of: &Of, view: &View, picture: &Arc<Picture>) {
        let is_worked = view.works.load(Ordering::Relaxed);
        if let Some(mark) = &view.shown.mark
            && stills::is_drawn(view.shown.since.elapsed(), is_worked)
        {
            self.stills.keep(of, mark.clone(), Arc::clone(picture));
        }
    }

    /// Opens the window for its small picture, once no other one is open, and
    /// closes it again. Nobody wants it any more when `asked` is gone.
    ///
    /// # Errors
    ///
    /// Fails when there is no window to see.
    pub async fn take(&self, who: &str, of: &Of, asked: Weak<()>) -> Result<(), Ended> {
        let wanted = || {
            asked.upgrade()?;
            self.engine.look(|told| {
                told.status.as_ref().filter(|it| stills::has_room(it))?;
                Mark::new(told, of)
            })
        };
        let photo = async || {
            let view = self.show(who, of, true).await?;
            let picture = stills::settled(view.look()).await;
            let picture = picture.map_err(|why| view.why(why));
            self.leave(who, view).await;
            tracing::info!(who, ?of, is_there = picture.is_ok(), "a small picture");
            picture
        };
        self.stills.take(of, wanted, photo).await
    }

    /// Opens the window for `who`, or lets them look too. [`leave`](Self::leave)
    /// is owed for it.
    ///
    /// # Errors
    ///
    /// Fails when there is no window to see.
    pub async fn show(&self, who: &str, of: &Of, is_small: bool) -> Result<View, Ended> {
        let mut open = self.open.lock().await;
        let by = Viewer {
            who: self.views.fetch_add(1, Ordering::Relaxed),
            is_small,
            works: false,
        };
        let view = |shown| View {
            shown,
            who: by.who,
            works: AtomicBool::new(false),
        };
        let good = |it: &Shown| is_good(&it.look.borrow(), it.is_replaced.load(Ordering::Relaxed));
        if let Some(there) = open.join(of, by, good) {
            there.shown.pace(there.is_small());
            return Ok(view(Arc::clone(&there.shown)));
        }
        if is_small && open.is_busy(good) {
            return Err(Ended::Other);
        }
        // The engine closes them.
        for shown in open.beside(of) {
            shown.is_replaced.store(true, Ordering::Relaxed);
        }
        // Of the others only what is there for a small picture, which can be taken
        // later: one window is open while this one opens, not two.
        for small in open.small(of) {
            small.shown.is_replaced.store(true, Ordering::Relaxed);
            self.close(who, &small.of).await;
        }
        let shown = match self.begin(who, of).await {
            Ok(shown) => Arc::new(shown),
            Err(why) => {
                // Also when the answer only came too late: it may still open.
                self.close(who, of).await;
                return Err(why);
            }
        };
        shown.pace(is_small);
        open.begin(of, &shown, by);
        Ok(view(shown))
    }

    async fn begin(&self, who: &str, of: &Of) -> Result<Shown, Ended> {
        // As it is before: what changes from now on may not be in its pictures.
        let mark = self.engine.look(|told| Mark::new(told, of));
        if let Err(error) = self.engine.ask(who, of.ask(How::Looks)).await {
            tracing::warn!(who, ?of, error, "a plug-in's window does not open");
            return Err(Ended::NotOpened);
        }
        // An older engine opened it, as it always did, and says nothing of it.
        let window = self.window(of).ok_or(Ended::Older)?;
        let shown = spawn_blocking(move || Shown::start(window, mark)).await;
        let (error, why) = match shown {
            Ok(Ok(shown)) => return Ok(shown),
            Ok(Err(error)) => (error.to_string(), ended(&error)),
            Err(error) => (error.to_string(), Ended::NotOpened),
        };
        tracing::warn!(who, ?of, error, "a plug-in's window cannot be shown");
        Err(why)
    }

    /// Where the engine says the window is.
    fn window(&self, of: &Of) -> Option<Window> {
        self.engine.look(|told| {
            let mut chains = told.status.as_ref()?.chains.iter();
            let chain = chains.find(|it| it.insert == of.insert)?;
            let window = chain.window.filter(|it| it.plugin == of.plugin)?;
            Some(Window {
                handle: window.handle,
                process: window.process,
            })
        })
    }

    async fn close(&self, who: &str, of: &Of) {
        if let Err(error) = self.engine.ask(who, of.ask(How::Closed)).await {
            tracing::warn!(who, ?of, error, "a plug-in's window stays open");
        }
    }

    /// Does what somebody did in the page of `who`, and says why not when it
    /// cannot be done. Before the first thing that may change something the
    /// engine hears that somebody works in the window now.
    ///
    /// # Errors
    ///
    /// Fails when the window cannot be worked any more.
    pub async fn act(
        &self,
        who: &str,
        view: &View,
        input: &Input,
    ) -> Result<Option<Missed>, Ended> {
        // A pointer that only passes changes nothing.
        let passes = matches!(input, Input::Move(_) | Input::Release(_));
        if !passes && !view.works.load(Ordering::Relaxed) {
            // Later than that it would come too late: whoever pressed has gone
            // on. When the engine has heard it by then, the next press is one in
            // a window that is worked in.
            let may = timeout(SOON, self.begin_work(who, view)).await;
            if may.is_err() {
                tracing::warn!(who, "the engine is busy, a press is dropped");
            }
            if may != Ok(true) {
                return Ok(Some(Missed::NotNow));
            }
            view.works.store(true, Ordering::Relaxed);
        }
        let (shown, page, input) = (Arc::clone(&view.shown), view.who, input.clone());
        // The display of the plug-ins may take its time.
        let done = spawn_blocking(move || shown.act(page, &input)).await;
        done.unwrap_or_else(|error| {
            tracing::error!(who, %error, "the hand in a plug-in's window broke");
            Err(Ended::Gone)
        })
    }

    /// Has the engine know that somebody works in the window. False: they cannot
    /// now.
    async fn begin_work(&self, who: &str, view: &View) -> bool {
        let mut open = self.open.lock().await;
        let Some(of) = open.works(&view.shown, view.who) else {
            return true;
        };
        let told = self.engine.ask(who, of.ask(How::Works)).await;
        if let Err(error) = &told {
            tracing::warn!(who, ?of, error, "nobody works in a plug-in's window now");
            open.rests(&view.shown, view.who);
        }
        told.is_ok()
    }

    /// The page of `who` does not look at it any more.
    pub async fn leave(&self, who: &str, view: View) {
        let (shown, page) = (Arc::clone(&view.shown), view.who);
        if spawn_blocking(move || shown.leaves(page)).await.is_err() {
            tracing::error!(who, "the hand in a plug-in's window broke");
        }
        let shown = view.shown;
        let mut open = self.open.lock().await;
        match open.leave(&shown, view.who) {
            Left::Closed(of) => self.close(who, &of).await,
            Left::Rests(of) => {
                if let Err(error) = self.engine.ask(who, of.ask(How::Looks)).await {
                    tracing::warn!(who, ?of, error, "a window is said to be worked in");
                }
            }
            Left::Nothing => {}
        }
        if let Some(nth) = open.place(&shown) {
            shown.pace(open.0[nth].is_small());
        }
        drop(open);
        // The last one waits for the picture that is just being taken, and nobody
        // for that.
        let who = who.to_owned();
        tokio::spawn(async move {
            if spawn_blocking(move || drop(shown)).await.is_err() {
                tracing::error!(who, "the end of a window's pictures broke");
            }
        });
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
        holder.did(1, &Input::Move(HERE));
        assert!(holder.lets(1) && holder.lets(2));
        holder.did(1, &Input::Press(HERE));
        holder.did(1, &Input::Move(HERE));
        assert!(holder.lets(1) && !holder.lets(2));
        assert!(!holder.leaves(2), "it held nothing");
        assert!(!holder.lets(2));
        holder.did(1, &Input::Release(HERE));
        assert!(holder.lets(2));
        // Gone with the finger still on it.
        holder.did(2, &Input::Press(HERE));
        assert!(holder.leaves(2));
        assert!(!holder.leaves(2));
        assert!(holder.lets(1));
    }

    #[test]
    fn why_nothing_was_done_is_told_to_who_wanted_something() {
        let mut holder = Holder::default();
        let press = Input::Press(HERE);
        // Nothing lies there, so nothing is held.
        for (error, why) in [
            (WindowError::Nothing(HERE), Missed::Nothing),
            (WindowError::NoField, Missed::NoField),
            (WindowError::NoKey('č'), Missed::NoKey),
            (WindowError::Held, Missed::Held),
        ] {
            assert_eq!(holder.act(1, &press, |_| Err(error)), Ok(Some(why)));
            assert!(holder.lets(2));
        }
        let gone = holder.act(1, &press, |_| Err(WindowError::Gone));
        assert_eq!(gone, Err(Ended::Gone));
        assert_eq!(holder.act(1, &press, |_| Ok(())), Ok(None));
        let never = |input: &Input| panic!("{input:?} of somebody else");
        assert_eq!(holder.act(2, &press, never), Ok(Some(Missed::Held)));
        for passes in [Input::Move(HERE), Input::Release(HERE)] {
            assert_eq!(holder.act(2, &passes, never), Ok(None));
        }
        assert_eq!(holder.act(1, &Input::Release(HERE), |_| Ok(())), Ok(None));
        assert_eq!(holder.act(2, &press, |_| Ok(())), Ok(None));
    }

    #[test]
    fn the_engine_is_asked_for_a_window_to_look_at_or_to_work_in() {
        let insert = InsertId {
            at: Place::Strip("one".into()),
            nth: 2,
        };
        let of = Of {
            insert: insert.clone(),
            plugin: 1,
        };
        for (how, open, looks) in [
            (How::Looks, true, true),
            (How::Works, true, false),
            (How::Closed, false, false),
        ] {
            let window = Command::Window {
                insert: insert.clone(),
                plugin: 1,
                open,
                looks,
            };
            assert_eq!(of.ask(how), window);
        }
    }

    #[test]
    fn nobody_is_shown_a_window_that_has_ended() {
        assert!(is_good(&Look::Coming, false));
        assert!(!is_good(&Look::Coming, true));
        assert!(!is_good(&Look::Ended(Ended::Gone), false));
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
        let by = |who| Viewer {
            who,
            is_small: who > 1,
            works: false,
        };
        let mut table = Table(Vec::new());
        let good = |ended: &AtomicU64| ended.load(Ordering::Relaxed) == 0;
        assert!(table.join(&of(0), by(1), good).is_none());
        let first = Arc::new(AtomicU64::new(0));
        table.begin(&of(0), &first, by(1));
        assert!(table.join(&of(1), by(2), good).is_none(), "another plug-in");
        assert_eq!(table.beside(&of(1)).count(), 1);
        assert_eq!(table.beside(&of(0)).count(), 0);
        assert!(table.is_busy(good));
        let elsewhere = Of {
            insert: InsertId {
                nth: 1,
                ..of(1).insert
            },
            plugin: 1,
        };
        assert_eq!(table.beside(&elsewhere).count(), 0, "another chain");
        let joined = table.join(&of(0), by(2), good).unwrap();
        assert!(Arc::ptr_eq(&joined.shown, &first) && !joined.is_small());
        assert_eq!(table.small(&of(1)).count(), 0, "somebody has it large");
        assert_eq!(table.leave(&first, 1), Left::Nothing, "one still looks");
        assert!(table.0[0].is_small());
        // Whoever opens another one does not wait for its picture.
        assert_eq!(table.small(&of(0)).count(), 0);
        let small: Vec<_> = table.small(&of(1)).map(|it| it.of.clone()).collect();
        assert_eq!(small, [of(0)]);

        // Its pictures end, and the next one who looks opens it again.
        first.store(1, Ordering::Relaxed);
        assert!(!table.is_busy(good));
        assert!(table.join(&of(0), by(3), good).is_none());
        let second = Arc::new(AtomicU64::new(0));
        table.begin(&of(0), &second, by(3));
        assert_eq!(table.leave(&first, 2), Left::Nothing, "it is open again");
        assert_eq!(table.leave(&second, 3), Left::Closed(of(0)));
        assert_eq!(table.leave(&second, 3), Left::Nothing);
    }

    #[test]
    fn the_engine_knows_whether_somebody_works_in_a_window() {
        let of = Of {
            insert: InsertId {
                at: Place::Strip("one".into()),
                nth: 0,
            },
            plugin: 0,
        };
        let by = |who| Viewer {
            who,
            is_small: false,
            works: false,
        };
        let mut table = Table(Vec::new());
        let shown = Arc::new(());
        table.begin(&of, &shown, by(1));
        for who in 2..5 {
            table.join(&of, by(who), |()| true);
        }
        // The first one, and again when that did not work.
        assert_eq!(table.works(&shown, 2), Some(of.clone()));
        table.rests(&shown, 2);
        assert_eq!(table.works(&shown, 2), Some(of.clone()));
        assert_eq!(table.works(&shown, 3), None);
        assert_eq!(table.works(&shown, 9), None, "nobody");
        assert_eq!(table.leave(&shown, 1), Left::Nothing);
        assert_eq!(table.leave(&shown, 2), Left::Nothing, "one still works");
        assert_eq!(table.leave(&shown, 3), Left::Rests(of.clone()));
        assert_eq!(table.works(&shown, 4), Some(of.clone()));
        assert_eq!(table.leave(&shown, 4), Left::Closed(of));
    }

    #[test]
    fn a_window_without_a_picture_is_not_said_to_be_gone() {
        for (error, why) in [
            (WindowError::NoPicture("none".into()), Ended::NoPicture),
            (WindowError::Minimised, Ended::NoPicture),
            (WindowError::Gone, Ended::Gone),
        ] {
            assert_eq!(ended(&error), why, "{error}");
        }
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
