//! Where the pointer is, for a plug-in that asks Windows for it.
//!
//! A posted message says where the hand is, but the computer's own pointer is
//! elsewhere. Most plug-ins of the stream are built with JUCE, and JUCE (6.1.6,
//! 7.0.12, 8) reads a press and a drag from the message, but it asks Windows for the
//! place when a wheel turns, when the pointer left the window (which Windows
//! says after every posted move, because its pointer never was there), and
//! twenty times a second while a menu is open. A menu closes when the process is
//! not the one in front. And before it gives an input to a knob it asks which
//! window is on top there: under another program's window it does nothing.
//!
//! So six functions of Windows are answered for the plug-in: in its own
//! process, in the import table of its own file only, on the thread of its
//! windows, and only while the hand works. Nothing else is touched. A plug-in
//! whose table does not name them is left as it is, and the [`Report`] says so.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use crate::{Spot, WindowError, system};

/// The environment variable that tells the plug-in's process to answer.
pub const VARIABLE: &str = "SMIXER_ANSWERS";

/// The functions, all of them in `user32.dll`.
pub(crate) const NAMES: [&str; 6] = [
    "GetMessagePos",
    "GetCursorPos",
    "SetCursorPos",
    "TrackMouseEvent",
    "GetForegroundWindow",
    "WindowFromPoint",
];

/// How long the plug-in is answered with the place of the hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answers {
    /// While it handles an input.
    Input,
    /// As long as the hand is there: until it is taken away, the computer's own
    /// mouse moves over the plug-in, or nothing came from it for 10 s.
    Hand,
}

impl FromStr for Answers {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "input" => Ok(Self::Input),
            "hand" => Ok(Self::Hand),
            _ => Err("the answers are `input` or `hand`".into()),
        }
    }
}

impl Answers {
    /// What [`VARIABLE`] says to the process that loads the plug-ins `files`.
    #[must_use]
    pub fn variable<'a>(self, files: impl IntoIterator<Item = &'a Path>) -> OsString {
        let mut value = OsString::from(match self {
            Self::Input => "input",
            Self::Hand => "hand",
        });
        for file in files {
            // No name of a file has it on Windows.
            value.push("|");
            value.push(file);
        }
        value
    }
}

/// For the main function of the process that loads plug-ins, on the thread of
/// their windows: answers from now on when [`VARIABLE`] says so, else nothing.
///
/// # Errors
///
/// Fails when the variable makes no sense, and when Windows refuses.
pub fn serve() -> Result<(), WindowError> {
    let Some(value) = std::env::var_os(VARIABLE) else {
        return Ok(());
    };
    let (answers, files) = wish(&value.to_string_lossy())
        .ok_or_else(|| WindowError::Refused(format!("{VARIABLE} makes no sense")))?;
    system::answer(answers, files)
}

fn wish(value: &str) -> Option<(Answers, Vec<PathBuf>)> {
    let (answers, files) = value.split_once('|')?;
    let files = files.split('|').map(PathBuf::from).collect();
    Some((answers.parse().ok()?, files))
}

/// What the plug-in asked for since its process began.
///
/// # Errors
///
/// Fails when that process does not answer, or not yet: it begins with the
/// first input.
pub fn report(process: u32) -> Result<Report, WindowError> {
    system::counts(process).map(|counts| Report::new(&counts))
}

/// What the plug-in asked Windows for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// How many files of the plug-in are loaded.
    pub files: u32,
    pub functions: Vec<Function>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub name: &'static str,
    /// In how many of the files it is answered. None means that it was not
    /// possible: their import tables do not name it.
    pub answered_in: u32,
    /// How often the plug-in asked, and how often it got the place of the hand
    /// and not what Windows says.
    pub asked: u32,
    pub answered: u32,
}

/// The numbers of a report as they go from one process to the other.
pub(crate) const COUNTS: usize = 1 + 3 * NAMES.len();

impl Report {
    fn new(counts: &[u32; COUNTS]) -> Self {
        let functions = NAMES.iter().zip(counts[1..].as_chunks::<3>().0);
        Self {
            files: counts[0],
            functions: functions
                .map(|(name, counts)| Function {
                    name,
                    answered_in: counts[0],
                    asked: counts[1],
                    answered: counts[2],
                })
                .collect(),
        }
    }
}

/// What the hand tells the plug-in's process, in a message of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// It is there, and an input follows.
    Here,
    /// The input is handled.
    Done,
    /// It was taken away.
    Away,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Mark {
    pub(crate) fn number(self) -> usize {
        match self {
            Self::Here => 1,
            Self::Done => 2,
            Self::Away => 3,
        }
    }

    pub(crate) fn of(number: usize) -> Option<Self> {
        [Self::Here, Self::Done, Self::Away]
            .into_iter()
            .find(|mark| mark.number() == number)
    }
}

/// How long the hand counts as there without an input.
const LONGEST: Duration = Duration::from_secs(10);

/// Where the hand is, as the plug-in's process knows it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Pointer {
    answers: Answers,
    hand: Option<Place>,
}

struct Place {
    spot: Spot,
    /// The plug-in's window it is in.
    window: u64,
    since: Instant,
    /// Where the computer's own pointer was then.
    own: Spot,
    /// An input is being handled.
    handling: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Pointer {
    pub(crate) const fn new(answers: Answers) -> Self {
        Self {
            answers,
            hand: None,
        }
    }

    /// The hand said `mark`, being at `spot` in `window`, while the computer's
    /// own pointer was at `own`.
    pub(crate) fn mark(&mut self, mark: Mark, spot: Spot, window: u64, own: Spot, now: Instant) {
        match (mark, self.answers) {
            (Mark::Here, _) => {
                self.hand = Some(Place {
                    spot,
                    window,
                    since: now,
                    own,
                    handling: true,
                });
            }
            (Mark::Done, Answers::Hand) => {
                if let Some(hand) = &mut self.hand {
                    hand.handling = false;
                }
            }
            (Mark::Done, Answers::Input) | (Mark::Away, _) => self.hand = None,
        }
    }

    /// The plug-in got a mouse message with the computer's own pointer at `own`.
    /// Between the marks it is one of the hand's. Windows also sends one when a
    /// window opens or closes under a pointer that rests, which is no mouse
    /// either.
    pub(crate) fn mouse(&mut self, own: Spot) {
        if self
            .hand
            .as_ref()
            .is_some_and(|hand| !hand.handling && hand.own != own)
        {
            self.hand = None;
        }
    }

    /// The place to answer with, and the window of the plug-in it is in.
    pub(crate) fn hand(&self, now: Instant) -> Option<(Spot, u64)> {
        self.hand
            .as_ref()
            .filter(|hand| now.saturating_duration_since(hand.since) < LONGEST)
            .map(|hand| (hand.spot, hand.window))
    }

    /// The plug-in put the pointer elsewhere, as it does after a drag that has
    /// no end. Its own mouse stays where it is.
    pub(crate) fn put(&mut self, spot: Spot) {
        if let Some(hand) = &mut self.hand {
            hand.spot = spot;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Spot = Spot { x: 700, y: -30 };
    const REST: Spot = Spot { x: 5, y: 6 };
    const WINDOW: u64 = 77;

    fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn an_input_is_answered_until_it_is_handled() {
        let now = Instant::now();
        let mut pointer = Pointer::new(Answers::Input);
        assert_eq!(pointer.hand(now), None);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now);
        assert_eq!(pointer.hand(now), Some((HERE, WINDOW)));
        pointer.mark(Mark::Done, HERE, WINDOW, REST, now);
        assert_eq!(pointer.hand(now), None);
    }

    #[test]
    fn a_hand_is_answered_until_it_is_taken_away() {
        let now = Instant::now();
        let mut pointer = Pointer::new(Answers::Hand);
        pointer.mark(Mark::Done, HERE, WINDOW, REST, now);
        assert_eq!(pointer.hand(now), None);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now);
        pointer.mark(Mark::Done, HERE, WINDOW, REST, now);
        assert_eq!(pointer.hand(now), Some((HERE, WINDOW)));
        pointer.mark(Mark::Away, HERE, WINDOW, REST, now);
        assert_eq!(pointer.hand(now), None);
    }

    #[test]
    fn a_hand_that_does_nothing_is_no_hand_after_ten_seconds() {
        let now = Instant::now();
        let mut pointer = Pointer::new(Answers::Hand);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now);
        pointer.mark(Mark::Done, HERE, WINDOW, REST, now + seconds(5));
        assert!(pointer.hand(now + seconds(9)).is_some());
        assert_eq!(pointer.hand(now + seconds(10)), None);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now + seconds(12));
        assert!(pointer.hand(now + seconds(21)).is_some());
    }

    #[test]
    fn the_mouse_of_the_computer_comes_first() {
        let now = Instant::now();
        let mut pointer = Pointer::new(Answers::Hand);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now);
        pointer.mouse(HERE);
        assert!(pointer.hand(now).is_some(), "that was the hand's own");
        pointer.mark(Mark::Done, HERE, WINDOW, REST, now);
        pointer.mouse(REST);
        assert!(pointer.hand(now).is_some(), "the mouse did not move");
        pointer.mouse(Spot { x: 5, y: 7 });
        assert_eq!(pointer.hand(now), None);
    }

    #[test]
    fn a_plug_in_puts_only_the_hand_elsewhere() {
        let now = Instant::now();
        let mut pointer = Pointer::new(Answers::Hand);
        pointer.put(REST);
        assert_eq!(pointer.hand(now), None);
        pointer.mark(Mark::Here, HERE, WINDOW, REST, now);
        pointer.put(Spot { x: 1, y: 2 });
        assert_eq!(pointer.hand(now), Some((Spot { x: 1, y: 2 }, WINDOW)));
    }

    #[test]
    fn the_marks_are_told_by_their_numbers() {
        for mark in [Mark::Here, Mark::Done, Mark::Away] {
            assert_eq!(Mark::of(mark.number()), Some(mark));
        }
        assert_eq!(Mark::of(0), None);
        assert_eq!(Mark::of(4), None);
    }

    #[test]
    fn the_variable_says_how_long_and_for_which_plug_in() {
        for (text, answers) in [("input", Answers::Input), ("hand", Answers::Hand)] {
            assert_eq!(text.parse(), Ok(answers));
            let files = ["/plug-ins/one.vst3", "/plug-ins/two.vst3"].map(Path::new);
            let value = answers.variable(files).into_string().unwrap();
            assert_eq!(wish(&value), Some((answers, files.map(Into::into).into())));
        }
        assert!("both".parse::<Answers>().is_err());
        assert_eq!(wish("both|/a.vst3"), None);
        assert_eq!(wish("hand"), None);
    }

    #[test]
    fn nobody_answers_unless_told_to() {
        assert_eq!(std::env::var_os(VARIABLE), None);
        assert_eq!(serve(), Ok(()));
    }

    #[test]
    fn the_report_has_the_numbers_of_each_function() {
        let counts = std::array::from_fn(|index| u32::try_from(index).unwrap());
        let report = Report::new(&counts);
        assert_eq!(report.files, 0);
        assert_eq!(report.functions.len(), 6);
        assert_eq!(
            report.functions[0],
            Function {
                name: "GetMessagePos",
                answered_in: 1,
                asked: 2,
                answered: 3,
            }
        );
        assert_eq!(
            report.functions[5],
            Function {
                name: "WindowFromPoint",
                answered_in: 16,
                asked: 17,
                answered: 18,
            }
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn other_systems_have_nothing_to_answer() {
        assert_eq!(report(1), Err(WindowError::System));
        let answer = system::answer(Answers::Input, Vec::new());
        assert_eq!(answer, Err(WindowError::System));
    }
}
