//! Where a program runs on its computer, and before whom.
//!
//! A mixer that shares its computer with other sound programs is told which
//! processors are its own. Its plug-ins run in processes of their own, which are
//! told in their environment, so that every new start has it from the first
//! moment on.
//!
//! Where Windows' own service for sound runs (MMCSS), the threads that compute
//! have their priority from it instead, whatever is said here.

use std::fmt;
use std::str::FromStr;

/// The variable a process with plug-ins finds its [`Room`] in.
pub(crate) const VARIABLE: &str = "SMIXER_ROOM";

/// Processors are told in one word of 64 bits.
const PROCESSORS: u32 = 64;

/// The processors a program may use and its priority. What is not said stays
/// as whoever started the program has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Room {
    /// One bit for each processor; 0 when nothing is said.
    processors: u64,
    priority: Option<Priority>,
}

/// Before whom a program gets a processor. The highest one is left out: it goes
/// before the computer's own drivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

impl Priority {
    const ALL: [(Self, &str); 4] = [
        (Self::BelowNormal, "below normal"),
        (Self::Normal, "normal"),
        (Self::AboveNormal, "above normal"),
        (Self::High, "high"),
    ];
}

impl fmt::Display for Priority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = Self::ALL.iter().find(|(priority, _)| priority == self);
        f.write_str(name.map_or("", |(_, name)| name))
    }
}

impl FromStr for Priority {
    type Err = RoomError;

    fn from_str(text: &str) -> Result<Self, RoomError> {
        let found = Self::ALL.iter().find(|(_, name)| *name == text);
        found
            .map(|(priority, _)| *priority)
            .ok_or_else(|| RoomError::Priority(text.into()))
    }
}

/// Why a program cannot have the room it is told.
#[derive(Debug, thiserror::Error)]
pub enum RoomError {
    #[error("there is no processor {0}: they count from 0 to 63")]
    Processor(u32),
    #[error("processors are given, but not one of them")]
    NoProcessor,
    #[error("{0:?} is no priority: it is below normal, normal, above normal or high")]
    Priority(String),
    #[error("this computer does not have all of the processors {0}")]
    NotThere(String),
    #[error("{0:?} says no processors and priority")]
    Text(String),
    #[error("only on Windows can a program be told where it runs")]
    System,
    #[error("Windows: {0}")]
    Refused(String),
}

impl Room {
    /// # Errors
    ///
    /// Fails for processors that cannot be there, and for an empty list of them.
    pub fn new(processors: Option<&[u32]>, priority: Option<Priority>) -> Result<Self, RoomError> {
        let mut bits = 0;
        for &processor in processors.unwrap_or_default() {
            if processor >= PROCESSORS {
                return Err(RoomError::Processor(processor));
            }
            bits |= 1 << processor;
        }
        if processors.is_some() && bits == 0 {
            return Err(RoomError::NoProcessor);
        }
        Ok(Self {
            processors: bits,
            priority,
        })
    }

    /// Whether nothing is said.
    #[must_use]
    pub fn is_open(&self) -> bool {
        *self == Self::default()
    }

    /// Has this process run there, all its threads and those to come.
    ///
    /// # Errors
    ///
    /// Fails when the computer does not have the processors or refuses, and on
    /// other systems than Windows. What was asked before the refusal holds.
    pub fn enter(&self) -> Result<(), RoomError> {
        self.check()?;
        if self.is_open() {
            return Ok(());
        }
        system::enter(self)
    }

    /// Whether a process could run there.
    ///
    /// # Errors
    ///
    /// As [`enter`](Self::enter).
    pub fn check(&self) -> Result<(), RoomError> {
        if self.is_open() {
            return Ok(());
        }
        match self.processors & !system::processors()? {
            0 => Ok(()),
            _ => Err(RoomError::NotThere(self.numbers())),
        }
    }

    fn numbers(&self) -> String {
        let numbers = (0..PROCESSORS).filter(|processor| self.processors >> processor & 1 == 1);
        numbers
            .map(|processor| processor.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// For people, and for a log.
impl fmt::Display for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.processors {
            0 => f.write_str("any processor")?,
            _ => write!(f, "processors {}", self.numbers())?,
        }
        match self.priority {
            Some(priority) => write!(f, ", priority {priority}"),
            None => Ok(()),
        }
    }
}

/// As it goes from one process to the other.
impl Room {
    pub(crate) fn to_variable(&self) -> String {
        let priority = self.priority.map(|priority| priority.to_string());
        format!("{} {}", self.processors, priority.unwrap_or_default())
    }

    pub(crate) fn from_variable(text: &str) -> Result<Self, RoomError> {
        let wrong = || RoomError::Text(text.into());
        let (processors, priority) = text.split_once(' ').ok_or_else(wrong)?;
        Ok(Self {
            processors: processors.parse().map_err(|_| wrong())?,
            priority: match priority {
                "" => None,
                priority => Some(priority.parse()?),
            },
        })
    }
}

#[cfg(windows)]
mod system {
    #![allow(unsafe_code)] // Windows' own functions.

    use windows::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess,
        GetProcessAffinityMask, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, SetPriorityClass,
        SetProcessAffinityMask,
    };

    use super::{Priority, Room, RoomError};

    fn refused(error: windows::core::Error) -> RoomError {
        RoomError::Refused(error.to_string())
    }

    /// Those the computer has, one bit each.
    pub(super) fn processors() -> Result<u64, RoomError> {
        let (mut mine, mut all) = (0, 0);
        // SAFETY: a process may always ask about itself, its own handle is not
        // closed, and both numbers live until the call is over.
        unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut all) }
            .map_err(refused)?;
        Ok(all as u64)
    }

    pub(super) fn enter(room: &Room) -> Result<(), RoomError> {
        // SAFETY: only this process itself is changed.
        let me = unsafe { GetCurrentProcess() };
        if room.processors != 0 {
            // SAFETY: as above; the processors are there.
            unsafe { SetProcessAffinityMask(me, room.processors as usize) }.map_err(refused)?;
        }
        let class = match room.priority {
            None => return Ok(()),
            Some(Priority::BelowNormal) => BELOW_NORMAL_PRIORITY_CLASS,
            Some(Priority::Normal) => NORMAL_PRIORITY_CLASS,
            Some(Priority::AboveNormal) => ABOVE_NORMAL_PRIORITY_CLASS,
            Some(Priority::High) => HIGH_PRIORITY_CLASS,
        };
        // SAFETY: as above.
        unsafe { SetPriorityClass(me, class) }.map_err(refused)
    }
}

#[cfg(not(windows))]
mod system {
    use super::{Room, RoomError};

    pub(super) fn processors() -> Result<u64, RoomError> {
        Err(RoomError::System)
    }

    pub(super) fn enter(_: &Room) -> Result<(), RoomError> {
        Err(RoomError::System)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(processors: &[u32], priority: Option<Priority>) -> Room {
        Room::new(Some(processors), priority).unwrap()
    }

    #[test]
    fn it_goes_from_one_process_to_the_other_as_it_is() {
        let rooms = [
            Room::default(),
            room(&[0, 1, 4, 63], None),
            Room::new(None, Some(Priority::High)).unwrap(),
            room(&[3], Some(Priority::BelowNormal)),
            room(&[3], Some(Priority::Normal)),
            room(&[3], Some(Priority::AboveNormal)),
        ];
        for room in rooms {
            assert_eq!(Room::from_variable(&room.to_variable()).unwrap(), room);
        }
        assert_eq!(room(&[0, 1, 4], None).to_variable(), "19 ");
        for wrong in ["", "19", "x high", "19 highest", "-1 high"] {
            assert!(Room::from_variable(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn it_says_what_it_is() {
        assert_eq!(Room::default().to_string(), "any processor");
        assert_eq!(
            room(&[4, 0, 63], Some(Priority::BelowNormal)).to_string(),
            "processors 0, 4, 63, priority below normal"
        );
    }

    #[test]
    fn processors_that_cannot_be_are_refused() {
        assert!(matches!(
            Room::new(Some(&[1, 64]), None),
            Err(RoomError::Processor(64))
        ));
        assert!(matches!(
            Room::new(Some(&[]), None),
            Err(RoomError::NoProcessor)
        ));
    }

    #[test]
    fn nothing_said_is_always_possible() {
        assert!(Room::default().is_open());
        Room::default().check().unwrap();
        Room::default().enter().unwrap();
        assert!(!room(&[0], None).is_open());
        assert!(!Room::new(None, Some(Priority::Normal)).unwrap().is_open());
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_it_says_that_it_does_nothing() {
        for done in [room(&[0], None).check(), room(&[0], None).enter()] {
            assert!(matches!(done, Err(RoomError::System)), "{done:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn processors_the_computer_does_not_have_are_refused() {
        room(&[0], Some(Priority::High)).check().unwrap();
        let there = system::processors().unwrap();
        let missing = (0..PROCESSORS).find(|processor| there >> processor & 1 == 0);
        // One with all 64 has none to miss.
        if let Some(missing) = missing {
            let done = room(&[0, missing], None).enter();
            assert!(matches!(done, Err(RoomError::NotThere(_))), "{done:?}");
        }
    }
}
