//! Pictures of a window, taken when something in it changed.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::raster::{self, Raster};
use crate::{Area, Pace, Spot, Window, WindowError, system};

/// How often the worker looks for menus the plug-in opened or closed, and
/// whether the window is still there. Windows tells neither by itself.
const LOOK: Duration = Duration::from_millis(100);

/// Without a picture for so long after the start there will be none.
const FIRST: Duration = Duration::from_secs(5);

/// How the pictures are to be.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// So many a second at most.
    pub per_second: u32,
    /// Of the JPEG, 1 to 100.
    pub quality: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            per_second: 10,
            quality: 60,
        }
    }
}

/// A picture of the plug-in's part of its window, with the menus it opened.
#[derive(Clone, Debug)]
pub struct Picture {
    /// The first one has 1, each next one more.
    pub number: u64,
    pub width: u32,
    pub height: u32,
    /// Where the corner of the plug-in's part lies in the picture. It is 0, 0
    /// unless a menu sticks out to the left or above.
    pub corner: Spot,
    pub jpeg: Vec<u8>,
    /// How long it took from the window to the JPEG.
    pub took: Duration,
}

impl Picture {
    /// The place in the window that the pixel `x`, `y` of the picture shows.
    #[must_use]
    pub fn spot(&self, x: i32, y: i32) -> Spot {
        Spot {
            x: x - self.corner.x,
            y: y - self.corner.y,
        }
    }
}

/// Takes the pictures on a thread of its own until it is dropped, or until the
/// window is gone. A window that stays as it is gives none.
pub struct Pictures {
    bell: Arc<Bell>,
    worker: Option<JoinHandle<()>>,
}

impl Pictures {
    /// `tell` gets each picture, or the reason why there are no more; after that
    /// it hears nothing. It runs on the thread that takes the pictures, so the
    /// next one waits for it, and it must not drop the `Pictures`.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone, and on other systems than Windows.
    pub fn start(
        window: Window,
        settings: Settings,
        mut tell: impl FnMut(Result<Picture, WindowError>) + Send + 'static,
    ) -> Result<Self, WindowError> {
        window.area()?;
        let bell = Arc::new(Bell::new(settings.per_second));
        let worker = std::thread::Builder::new().name("window".into()).spawn({
            let bell = Arc::clone(&bell);
            move || {
                let end = system::Pixels::open(window, &bell).and_then(|mut pixels| {
                    take(&mut pixels, &bell, settings.quality, FIRST, &mut tell)
                });
                if let Err(error) = end {
                    tell(Err(error));
                }
            }
        });
        let worker = worker.map_err(|error| WindowError::Refused(error.to_string()))?;
        Ok(Self {
            bell,
            worker: Some(worker),
        })
    }

    /// From now on at most so many a second.
    pub fn at_most(&self, per_second: u32) {
        self.bell.per_second.store(per_second, Relaxed);
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.bell.stop();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("the thread that takes the pictures of a window broke");
        }
    }
}

/// Where the pixels come from.
pub(crate) trait Source {
    /// Whether something changed that the bell does not ring for: a menu.
    fn look(&mut self) -> Result<bool, WindowError>;

    /// The plug-in's part of the window as it is now, and the menus on it, the
    /// last one in front. Nothing while Windows has not given a frame yet.
    fn parts(&mut self) -> Result<Vec<(Area, Raster)>, WindowError>;

    /// What Windows gave so far, for the log when it made no picture.
    fn account(&self) -> String;
}

/// Takes pictures until the bell says stop.
fn take(
    source: &mut impl Source,
    bell: &Bell,
    quality: u8,
    first: Duration,
    tell: &mut impl FnMut(Result<Picture, WindowError>),
) -> Result<(), WindowError> {
    let start = Instant::now();
    let mut pace = Pace::new(bell.per_second.load(Relaxed));
    let mut last: Option<(Spot, Raster)> = None;
    let mut number = 0;
    while let Some(rung) = bell.wait(LOOK) {
        if source.look()? || rung {
            pace.at_most(bell.per_second.load(Relaxed));
            if !bell.rest(pace.wait(Instant::now())) {
                return Ok(());
            }
            let begun = Instant::now();
            let parts = source.parts()?;
            let corner = parts.first().map(|(area, _)| *area);
            if let (Some(window), Some((whole, raster))) = (corner, raster::lay(&parts)) {
                pace.taken(begun);
                let corner = Spot {
                    x: window.left - whole.left,
                    y: window.top - whole.top,
                };
                // A plug-in also paints when nothing looks different after it.
                let now = (corner, raster);
                if last.as_ref() == Some(&now) {
                    continue;
                }
                number += 1;
                tell(Ok(Picture {
                    number,
                    width: now.1.width,
                    height: now.1.height,
                    corner,
                    jpeg: raster::jpeg(&now.1, quality)?,
                    took: begun.elapsed(),
                }));
                last = Some(now);
            }
        }
        if number == 0 && start.elapsed() >= first {
            return Err(WindowError::NoPicture(format!(
                "none came within {} s, {}",
                first.as_secs_f32(),
                source.account()
            )));
        }
    }
    Ok(())
}

/// Rings when the window changed, and when the pictures are to end.
#[derive(Default)]
pub(crate) struct Bell {
    rung: Mutex<Rung>,
    heard: Condvar,
    /// So many pictures may be taken.
    per_second: AtomicU32,
}

#[derive(Default)]
struct Rung {
    change: bool,
    stop: bool,
}

impl Bell {
    fn new(per_second: u32) -> Self {
        Self {
            per_second: per_second.into(),
            ..Self::default()
        }
    }

    /// The window changed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn change(&self) {
        self.rung().change = true;
        self.heard.notify_all();
    }

    fn stop(&self) {
        self.rung().stop = true;
        self.heard.notify_all();
    }

    /// Waits until the window changed, but no longer than `longest`: whether it
    /// did. None when it is over.
    fn wait(&self, longest: Duration) -> Option<bool> {
        let (mut rung, _) = self
            .heard
            .wait_timeout_while(self.rung(), longest, |rung| !rung.change && !rung.stop)
            .unwrap_or_else(PoisonError::into_inner);
        (!rung.stop).then(|| std::mem::take(&mut rung.change))
    }

    /// Waits so long, whatever changes, and forgets it: the picture taken next
    /// shows it. False when it is over.
    fn rest(&self, long: Duration) -> bool {
        let (mut rung, _) = self
            .heard
            .wait_timeout_while(self.rung(), long, |rung| !rung.stop)
            .unwrap_or_else(PoisonError::into_inner);
        rung.change = false;
        !rung.stop
    }

    fn rung(&self) -> MutexGuard<'_, Rung> {
        self.rung.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    /// A window of one colour at 10, 20 on the desktop.
    fn window(colour: u8) -> (Area, Raster) {
        part(10, 20, 8, colour)
    }

    fn part(left: i32, top: i32, side: u32, colour: u8) -> (Area, Raster) {
        let area = Area {
            left,
            top,
            width: side,
            height: side,
        };
        let raster = Raster {
            width: side,
            height: side,
            pixels: vec![colour; (side * side) as usize * raster::PIXEL],
        };
        (area, raster)
    }

    /// Gives what it was told to, one after another, and rings for each; then
    /// it is over, or gives nothing for ever.
    struct Script<'a> {
        bell: &'a Bell,
        looks: VecDeque<Result<bool, WindowError>>,
        parts: VecDeque<Result<Vec<(Area, Raster)>, WindowError>>,
        taken: Vec<Instant>,
        is_endless: bool,
    }

    impl<'a> Script<'a> {
        fn new<const N: usize>(
            bell: &'a Bell,
            parts: [Result<Vec<(Area, Raster)>, WindowError>; N],
        ) -> Self {
            bell.change();
            Self {
                bell,
                looks: VecDeque::new(),
                parts: parts.into(),
                taken: Vec::new(),
                is_endless: false,
            }
        }
    }

    impl Source for Script<'_> {
        fn look(&mut self) -> Result<bool, WindowError> {
            self.looks.pop_front().unwrap_or(Ok(false))
        }

        fn parts(&mut self) -> Result<Vec<(Area, Raster)>, WindowError> {
            self.taken.push(Instant::now());
            let parts = self.parts.pop_front();
            if self.parts.is_empty() && !self.is_endless {
                self.bell.stop();
            } else {
                self.bell.change();
            }
            parts.unwrap_or(Ok(vec![]))
        }

        fn account(&self) -> String {
            "a script of nothing".into()
        }
    }

    const FAST: Settings = Settings {
        per_second: 1000,
        quality: 60,
    };

    /// The pictures of `source`, and how it ended.
    fn all(
        source: &mut Script<'_>,
        settings: Settings,
        first: Duration,
    ) -> (Vec<Picture>, Result<(), WindowError>) {
        let mut pictures = Vec::new();
        let bell = source.bell;
        bell.per_second.store(settings.per_second, Relaxed);
        let end = take(source, bell, settings.quality, first, &mut |picture| {
            pictures.push(picture.unwrap());
        });
        (pictures, end)
    }

    #[test]
    fn every_change_gives_a_picture_and_no_change_none() {
        let bell = Bell::default();
        let mut script = Script::new(
            &bell,
            [
                Ok(vec![window(1)]),
                Ok(vec![window(1)]),
                Ok(vec![]),
                Ok(vec![window(200)]),
                Ok(vec![window(1)]),
            ],
        );
        let (pictures, end) = all(&mut script, FAST, FIRST);
        assert_eq!(end, Ok(()));
        assert_eq!(
            pictures.iter().map(|p| p.number).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        for picture in &pictures {
            assert_eq!((picture.width, picture.height), (8, 8));
            assert_eq!(picture.corner, Spot { x: 0, y: 0 });
            assert!(picture.jpeg.starts_with(&[0xff, 0xd8]), "no JPEG");
        }
        assert_eq!(pictures[0].jpeg, pictures[2].jpeg);
        assert_ne!(pictures[0].jpeg, pictures[1].jpeg);
    }

    #[test]
    fn a_menu_that_sticks_out_moves_the_corner() {
        let bell = Bell::default();
        let menu = part(7, 18, 4, 9);
        let mut script = Script::new(&bell, [Ok(vec![window(1), menu])]);
        let (pictures, _) = all(&mut script, FAST, FIRST);
        let picture = &pictures[0];
        assert_eq!((picture.width, picture.height), (11, 10));
        assert_eq!(picture.corner, Spot { x: 3, y: 2 });
        assert_eq!(picture.spot(3, 2), Spot { x: 0, y: 0 });
        assert_eq!(picture.spot(1, 7), Spot { x: -2, y: 5 });
    }

    #[test]
    fn a_menu_gives_a_picture_without_the_bell() {
        let bell = Bell::default();
        let mut script = Script::new(&bell, [Ok(vec![window(1)])]);
        assert_eq!(bell.wait(ms(0)), Some(true));
        script.looks = [Ok(false), Ok(true)].into();
        let start = Instant::now();
        assert_eq!(all(&mut script, FAST, FIRST).0.len(), 1);
        assert!(start.elapsed() >= LOOK, "it looked again and again");
    }

    #[test]
    fn the_pictures_keep_their_pace() {
        let bell = Bell::default();
        let mut script = Script::new(&bell, [1, 2, 3].map(|colour| Ok(vec![window(colour)])));
        let slow = Settings {
            per_second: 20,
            ..FAST
        };
        assert_eq!(all(&mut script, slow, FIRST).0.len(), 3);
        for pair in script.taken.windows(2) {
            assert!(pair[1] - pair[0] >= ms(50), "{:?}", pair[1] - pair[0]);
        }
    }

    #[test]
    fn they_come_slower_when_they_are_told_to() {
        let bell = Bell::new(FAST.per_second);
        let mut script = Script::new(&bell, [1, 2, 3].map(|colour| Ok(vec![window(colour)])));
        let mut told = |picture: Result<Picture, _>| {
            if picture.unwrap().number == 2 {
                bell.per_second.store(20, Relaxed);
            }
        };
        take(&mut script, &bell, FAST.quality, FIRST, &mut told).unwrap();
        let [first, second, third] = script.taken[..] else {
            panic!("{:?}", script.taken)
        };
        assert!(third - second >= ms(50) && second - first < third - second);
    }

    #[test]
    fn no_picture_at_all_is_said() {
        let bell = Bell::default();
        let mut script = Script::new(&bell, []);
        script.is_endless = true;
        let (pictures, end) = all(&mut script, FAST, ms(30));
        assert!(pictures.is_empty());
        let error = end.unwrap_err().to_string();
        assert!(
            error.contains("none came within 0.03 s, a script of nothing"),
            "{error}"
        );
    }

    #[test]
    fn a_window_that_stays_as_it_is_goes_on() {
        let bell = Bell::default();
        let mut script = Script::new(&bell, [Ok(vec![window(1)]), Ok(vec![window(2)])]);
        script.looks = [Ok(false), Ok(false), Ok(false)].into();
        let (pictures, end) = all(&mut script, FAST, ms(0));
        assert_eq!((pictures.len(), end), (2, Ok(())));
    }

    #[test]
    fn the_end_of_the_window_is_the_end_of_the_pictures() {
        let bell = Bell::default();
        let mut script = Script::new(&bell, [Ok(vec![window(1)]), Err(WindowError::Minimised)]);
        let (pictures, end) = all(&mut script, FAST, FIRST);
        assert_eq!((pictures.len(), end), (1, Err(WindowError::Minimised)));

        let bell = Bell::default();
        let mut script = Script::new(&bell, [Ok(vec![window(1)])]);
        script.looks = [Err(WindowError::Gone)].into();
        let (pictures, end) = all(&mut script, FAST, FIRST);
        assert_eq!((pictures.len(), end), (0, Err(WindowError::Gone)));
    }

    #[test]
    fn it_ends_while_it_waits() {
        let long = Duration::from_secs(600);
        let bell = Bell::default();
        assert!(bell.rest(ms(1)));
        std::thread::scope(|scope| {
            let rests = scope.spawn(|| bell.rest(long));
            bell.change();
            bell.stop();
            assert!(!rests.join().unwrap());
        });
        assert_eq!(bell.wait(ms(0)), None);

        let bell = Bell::default();
        std::thread::scope(|scope| {
            let waits = scope.spawn(|| bell.wait(long));
            std::thread::sleep(ms(20));
            bell.stop();
            assert_eq!(waits.join().unwrap(), None);
        });
    }

    #[test]
    fn the_bell_is_heard_once_and_the_rest_forgets_it() {
        let bell = Bell::default();
        let start = Instant::now();
        assert_eq!(bell.wait(ms(20)), Some(false));
        assert!(start.elapsed() >= ms(20));
        bell.change();
        bell.change();
        assert_eq!(bell.wait(Duration::from_secs(600)), Some(true));
        assert_eq!(bell.wait(ms(1)), Some(false));
        bell.change();
        let start = Instant::now();
        assert!(bell.rest(ms(20)));
        assert!(start.elapsed() >= ms(20));
        assert_eq!(bell.wait(ms(1)), Some(false));
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_say_so_at_once() {
        let window = Window {
            handle: 1,
            process: 1,
        };
        let told = |_| unreachable!("there is no picture");
        let error = Pictures::start(window, Settings::default(), told).err();
        assert_eq!(error, Some(WindowError::System));
    }
}
