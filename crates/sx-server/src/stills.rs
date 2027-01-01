//! The small pictures of plug-ins' windows. An open window draws itself without
//! end, and several of them take what the plug-ins need to be in time (#39). So
//! one window after the other is opened for its picture, however many pages
//! want one, and what was taken is kept until it is out of date.

use std::sync::Arc;
use std::time::Duration;

use astack_window::{Picture, Reader};
use sx_proto::{ChainState, Ended, LessonState, LessonStatus, Status, TuningStatus};
use tokio::sync::{Mutex, watch};

use crate::engine::Told;
use crate::window::{Look, Of};

/// After its first picture a window still gets ready: its curves and meters
/// come a moment later.
const SETTLES: Duration = Duration::from_millis(1_500);
/// So long its first picture may take. Else a window that never shows anything
/// would keep all others waiting.
const COMES: Duration = Duration::from_secs(15);
/// Between two windows, so that the sound has the computer for itself again; and
/// before it is tried again when somebody works in a window.
const RESTS: Duration = Duration::from_secs(1);

/// What a picture shows: it is out of date once this is another one. What
/// somebody does in a window by hand is not in it; the pictures of that window
/// are kept as they come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// The engine's start.
    run: String,
    /// How often the saved tuning took the place of the one of now, whose windows
    /// these are.
    used: u64,
    /// How often its process was started again, with the settings last saved.
    restarts: u64,
}

impl Mark {
    /// Nothing while the plug-in does not run.
    pub fn new(told: &Told, of: &Of) -> Option<Self> {
        let status = told.status.as_ref()?;
        let chain = status.chains.iter().find(|it| it.insert == of.insert)?;
        if !matches!(chain.state, ChainState::Running | ChainState::Off) {
            return None;
        }
        Some(Self {
            run: told.server.engine.as_ref()?.run.clone(),
            used: status.tuning.as_ref().map_or(0, |tuning| tuning.used),
            restarts: chain.restarts,
        })
    }
}

/// Whether the computer has room for a window: other plug-ins run beside those of
/// the sound while two tunings are compared and while some learn.
pub fn has_room(status: &Status) -> bool {
    let compares = |tuning: &TuningStatus| tuning.is_saved || tuning.is_coming;
    let learns = |lesson: &LessonStatus| {
        use LessonState::{Learns, Loads, Waits};
        matches!(lesson.state, Loads | Waits | Learns)
    };
    !status.tuning.as_ref().is_some_and(compares) && !status.lessons.iter().any(learns)
}

struct Still {
    of: Of,
    mark: Mark,
    picture: Arc<Picture>,
}

#[derive(Default)]
pub struct Stills {
    kept: watch::Sender<Vec<Still>>,
    /// Whose window is open for a picture.
    turn: Mutex<()>,
}

impl Stills {
    /// Whether there may be other pictures than before.
    pub fn listen(&self) -> Changes {
        Changes(self.kept.subscribe())
    }

    pub fn keep(&self, of: &Of, mark: Mark, picture: Arc<Picture>) {
        self.kept.send_modify(|kept| {
            kept.retain(|it| it.of != *of);
            kept.push(Still {
                of: of.clone(),
                mark,
                picture,
            });
        });
    }

    pub fn kept(&self, of: &Of, mark: &Mark) -> Option<Arc<Picture>> {
        let kept = self.kept.borrow();
        let still = kept.iter().find(|it| it.of == *of && it.mark == *mark)?;
        Some(Arc::clone(&still.picture))
    }

    /// Has the picture taken once it is this window's turn. `wanted` says what it
    /// has to show then; nothing: it cannot be taken now, or nobody wants it any
    /// more.
    ///
    /// # Errors
    ///
    /// Fails when there is no window to see. That it has to wait is no fault:
    /// whoever still wants the picture asks again.
    pub async fn take(
        &self,
        of: &Of,
        wanted: impl Fn() -> Option<Mark>,
        photo: impl AsyncFnOnce() -> Result<Arc<Picture>, Ended>,
    ) -> Result<(), Ended> {
        let _turn = self.turn.lock().await;
        let Some(mark) = wanted().filter(|mark| self.kept(of, mark).is_none()) else {
            return Ok(());
        };
        let taken = photo().await;
        let result = match taken {
            // What changed meanwhile has it taken anew.
            Ok(picture) => {
                self.keep(of, mark, picture);
                Ok(())
            }
            Err(Ended::Other) => Ok(()),
            Err(why) => Err(why),
        };
        tokio::time::sleep(RESTS).await;
        result
    }
}

/// Tells when other pictures are kept.
pub struct Changes(watch::Receiver<Vec<Still>>);

impl Changes {
    pub async fn next(&mut self) {
        if self.0.changed().await.is_err() {
            // The server ends.
            std::future::pending::<()>().await;
        }
    }
}

/// What a page has of the small picture of one window. It gets the next one when
/// it has seen the one before.
#[derive(Default)]
pub struct Sends {
    reader: Reader,
    last: Option<Arc<Picture>>,
    number: u64,
}

impl Sends {
    /// The number with which the picture goes to the page now; nothing: it has it
    /// already, or has not seen the last one yet.
    pub fn next(&mut self, picture: &Arc<Picture>) -> Option<u64> {
        let has = self
            .last
            .as_ref()
            .is_some_and(|it| Arc::ptr_eq(it, picture));
        if has || !self.reader.takes(self.number + 1) {
            return None;
        }
        self.number += 1;
        self.reader.sent(self.number);
        self.last = Some(Arc::clone(picture));
        Some(self.number)
    }

    pub fn seen(&mut self, number: u64) {
        self.reader.seen(number);
    }
}

/// The picture of a window that has just been opened, once it is ready.
pub async fn settled(mut look: watch::Receiver<Look>) -> Result<Arc<Picture>, Ended> {
    let comes = look.wait_for(|look| !matches!(look, Look::Coming));
    match tokio::time::timeout(COMES, comes).await {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => return Err(Ended::Gone),
        Err(_) => return Err(Ended::NoPicture),
    }
    // Unless it ends before.
    let ends = look.wait_for(|look| matches!(look, Look::Ended(_)));
    let _ = tokio::time::timeout(SETTLES, ends).await;
    match &*look.borrow() {
        Look::Now(picture) => Ok(Arc::clone(picture)),
        Look::Ended(why) => Err(*why),
        Look::Coming => Err(Ended::NoPicture),
    }
}

/// Whether a window that somebody opened shows all of itself after so long. It
/// does when somebody works in it: they saw it.
pub fn is_drawn(open_for: Duration, is_worked: bool) -> bool {
    is_worked || open_for >= SETTLES
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use astack_window::Spot;
    use sx_proto::{ChainStatus, EngineView, InsertId, Place, PluginId, PluginStatus, ServerView};

    use super::*;

    #[test]
    fn a_window_that_was_opened_and_closed_at_once_gives_no_picture() {
        assert!(!is_drawn(SETTLES / 2, false));
        assert!(is_drawn(SETTLES / 2, true));
        assert!(is_drawn(SETTLES, false));
    }

    fn of(nth: usize) -> Of {
        Of {
            insert: InsertId {
                at: Place::Strip("one".into()),
                nth,
            },
            plugin: 0,
        }
    }

    fn picture(number: u64) -> Arc<Picture> {
        Arc::new(Picture {
            number,
            width: 2,
            height: 1,
            corner: Spot { x: 0, y: 0 },
            jpeg: Vec::new(),
            took: Duration::ZERO,
        })
    }

    fn told() -> Told {
        let chain = |nth| ChainStatus {
            insert: of(nth).insert,
            state: ChainState::Running,
            latency_ms: 0.0,
            problem: None,
            restarts: 0,
            missed: 0,
            dry: 0,
            window: None,
            plugins: vec![PluginStatus::default()],
        };
        Told {
            server: ServerView {
                engine: Some(EngineView {
                    version: "1".into(),
                    run: "first".into(),
                }),
                ..ServerView::default()
            },
            status: Some(Status {
                chains: vec![chain(0), chain(1)],
                tuning: Some(TuningStatus::default()),
                ..Status::default()
            }),
            ..Told::default()
        }
    }

    #[test]
    fn a_picture_is_out_of_date_once_the_plug_in_has_other_settings() {
        let stills = Stills::default();
        let now = Mark::new(&told(), &of(0)).unwrap();
        stills.keep(&of(0), now.clone(), picture(1));
        assert_eq!(stills.kept(&of(0), &now).unwrap().number, 1);
        assert!(stills.kept(&of(1), &now).is_none(), "another plug-in's");

        type Change = fn(&mut Told);
        let changes: [Change; 3] = [
            |told| told.status.as_mut().unwrap().chains[0].restarts = 1,
            |told| told.server.engine.as_mut().unwrap().run = "second".into(),
            |told| tuning(told).used = 1,
        ];
        for change in changes {
            let mut told = told();
            change(&mut told);
            let mark = Mark::new(&told, &of(0)).unwrap();
            assert!(stills.kept(&of(0), &mark).is_none(), "{mark:?}");
        }
        // The windows are those of the tuning of now, whatever is heard.
        let mut saved = told();
        tuning(&mut saved).saved_at = Some(3);
        tuning(&mut saved).is_saved = true;
        assert_eq!(Mark::new(&saved, &of(0)), Some(now.clone()));

        stills.keep(&of(1), now.clone(), picture(2));
        stills.keep(&of(0), now.clone(), picture(3));
        assert_eq!(stills.kept(&of(0), &now).unwrap().number, 3);
        assert_eq!(stills.kept(&of(1), &now).unwrap().number, 2);
        assert_eq!(stills.kept.borrow().len(), 2);
    }

    #[test]
    fn no_window_is_opened_while_plug_ins_run_twice() {
        let of_now = told().status.unwrap();
        assert!(has_room(&of_now) && has_room(&Status::default()));
        let changes: [fn(&mut TuningStatus); 2] = [
            |tuning| tuning.is_saved = true,
            |tuning| tuning.is_coming = true,
        ];
        for change in changes {
            let mut told = told();
            change(tuning(&mut told));
            assert!(!has_room(&told.status.unwrap()));
        }
        let lesson = |state| LessonStatus {
            plugin: PluginId {
                insert: of(0).insert,
                plugin: 0,
            },
            state,
            lufs: None,
            problem: None,
            changes: Vec::new(),
        };
        for (state, has) in [
            (LessonState::Loads, false),
            (LessonState::Waits, false),
            (LessonState::Learns, false),
            (LessonState::Learned, true),
        ] {
            let mut status = of_now.clone();
            status.lessons = vec![lesson(LessonState::Learned), lesson(state)];
            assert_eq!(has_room(&status), has, "{state:?}");
        }
    }

    fn tuning(told: &mut Told) -> &mut TuningStatus {
        let status = told.status.as_mut().unwrap();
        status.tuning.as_mut().unwrap()
    }

    #[test]
    fn a_plug_in_that_does_not_run_has_no_picture() {
        assert!(Mark::new(&Told::default(), &of(0)).is_none());
        assert!(Mark::new(&told(), &of(2)).is_none());
        let mut down = told();
        down.status.as_mut().unwrap().chains[0].state = ChainState::Starting;
        assert!(Mark::new(&down, &of(0)).is_none());
        down.status.as_mut().unwrap().chains[0].state = ChainState::Off;
        assert!(Mark::new(&down, &of(0)).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn one_window_is_open_at_a_time_and_each_is_opened_once() {
        let stills = Arc::new(Stills::default());
        let (open, most, photos) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        let mark = Mark::new(&told(), &of(0)).unwrap();
        // Two pages want the pictures of three plug-ins.
        let all = [0, 1, 2, 0, 1, 2].map(|nth| {
            let (stills, mark) = (Arc::clone(&stills), mark.clone());
            let (open, most) = (Arc::clone(&open), Arc::clone(&most));
            let photos = Arc::clone(&photos);
            tokio::spawn(async move {
                let photo = async || {
                    let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(SETTLES).await;
                    open.fetch_sub(1, Ordering::SeqCst);
                    let number = photos.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok(picture(number as u64))
                };
                stills.take(&of(nth), || Some(mark.clone()), photo).await
            })
        });
        let began = tokio::time::Instant::now();
        for one in all {
            assert_eq!(one.await.unwrap(), Ok(()));
        }
        assert_eq!(most.load(Ordering::SeqCst), 1);
        assert_eq!(photos.load(Ordering::SeqCst), 3);
        assert!(began.elapsed() >= (SETTLES + RESTS) * 3, "the sound rests");
        for nth in 0..3 {
            assert!(stills.kept(&of(nth), &mark).is_some());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn why_there_is_no_picture_is_told_unless_it_only_has_to_wait() {
        let stills = Stills::default();
        let mark = Mark::new(&told(), &of(0));
        let of = of(0);
        let gone = stills.take(&of, || mark.clone(), async || Err(Ended::NoPicture));
        assert_eq!(gone.await, Err(Ended::NoPicture));
        let busy = stills.take(&of, || mark.clone(), async || Err(Ended::Other));
        assert_eq!(busy.await, Ok(()));
        assert!(stills.kept(&of, mark.as_ref().unwrap()).is_none());
        // Nobody wants it any more.
        let never = async || panic!("a window is opened for nobody");
        assert_eq!(stills.take(&of, || None, never).await, Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_is_shown_once_it_is_ready() {
        let (tell, look) = watch::channel(Look::Coming);
        let shown = tokio::spawn(settled(look.clone()));
        tokio::time::sleep(Duration::from_secs(3)).await;
        tell.send_replace(Look::Now(picture(1)));
        tokio::time::sleep(SETTLES / 2).await;
        tell.send_replace(Look::Now(picture(2)));
        assert_eq!(shown.await.unwrap().unwrap().number, 2);

        tell.send_replace(Look::Ended(Ended::NoPicture));
        assert_eq!(settled(look.clone()).await.unwrap_err(), Ended::NoPicture);
        tell.send_replace(Look::Now(picture(3)));
        let shown = tokio::spawn(settled(look));
        tokio::time::sleep(SETTLES / 2).await;
        tell.send_replace(Look::Ended(Ended::Gone));
        assert_eq!(shown.await.unwrap().unwrap_err(), Ended::Gone);

        // Nobody waits for ever for one that shows nothing.
        let (_tell, look) = watch::channel(Look::Coming);
        let began = tokio::time::Instant::now();
        assert_eq!(settled(look).await.unwrap_err(), Ended::NoPicture);
        assert_eq!(began.elapsed(), COMES);
        let (tell, look) = watch::channel(Look::Coming);
        drop(tell);
        assert_eq!(settled(look).await.unwrap_err(), Ended::Gone);
    }

    #[tokio::test(start_paused = true)]
    async fn who_waits_for_a_picture_hears_of_each_that_is_kept() {
        let stills = Stills::default();
        let mark = Mark::new(&told(), &of(0)).unwrap();
        stills.keep(&of(0), mark.clone(), picture(1));
        let mut changes = stills.listen();
        for number in [2, 3] {
            let quiet = tokio::time::timeout(RESTS, changes.next()).await;
            assert!(quiet.is_err(), "nothing was kept since");
            stills.keep(&of(1), mark.clone(), picture(number));
            changes.next().await;
        }
    }

    #[test]
    fn a_page_gets_each_picture_once_and_when_it_has_seen_the_last_one() {
        let mut sends = Sends::default();
        let [first, second, third] = [1, 2, 3].map(picture);
        assert_eq!(sends.next(&first), Some(1));
        assert_eq!(sends.next(&second), None, "the first one is on its way");
        sends.seen(1);
        assert_eq!(sends.next(&first), None, "it has that one");
        assert_eq!(sends.next(&second), Some(2));
        sends.seen(1);
        assert_eq!(sends.next(&third), None);
        sends.seen(2);
        assert_eq!(sends.next(&third), Some(3));
    }
}
