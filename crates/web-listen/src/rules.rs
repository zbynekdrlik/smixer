//! When a page plays, connects and gives up. Pure: [`Listen`] says what is to
//! be done, and the page does it.

/// Before a lost connection is made again.
pub const AGAIN_MS: u32 = 1000;
/// So many connections in a row that never opened, and the page stops trying.
pub const FAILED_OPENS: u32 = 3;
/// Where the volume stands at first.
pub const VOLUME: f64 = 0.75;
/// The volume at the right end and just above the left one, which is silence.
const LOUDEST_DB: f64 = 12.0;
const SOFTEST_DB: f64 = -36.0;

/// Where the listening stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    /// It connects, or waits for the first packet.
    Opening,
    Playing,
    /// The server says why there is no sound now.
    Silent(String),
    /// The connection broke off and is made again.
    Lost,
    /// The browser cannot play it: too old, or the page is not secure.
    CannotPlay,
    /// No connection ever opened.
    NoServer,
}

/// What the page is to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Start the player: at once, while the finger is still on the key. Later a
    /// browser does not let a page sound.
    Play,
    Silence,
    Open,
    /// Open again after [`AGAIN_MS`], if [`Listen::is_due`] with this turn then.
    OpenAgain(u32),
    Close,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listen {
    phase: Phase,
    /// Of the newest wait before a connection.
    turn: u32,
    failed: u32,
    /// Since the key was pressed. Then a lost connection is a pause, however
    /// long, and not a server that has nothing to listen to.
    has_opened: bool,
}

impl Listen {
    #[must_use]
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Whether the key is lit: it listens or tries to.
    #[must_use]
    pub fn is_on(&self) -> bool {
        matches!(
            self.phase,
            Phase::Opening | Phase::Playing | Phase::Silent(_) | Phase::Lost
        )
    }

    /// The key was pressed; `can` the browser play at all?
    pub fn press(&mut self, can: bool) -> Vec<Act> {
        if self.is_on() {
            return self.end(Phase::Off);
        }
        // A wait of the time before is over too.
        let turn = self.turn + 1;
        *self = Self {
            turn,
            ..Self::default()
        };
        if !can {
            self.phase = Phase::CannotPlay;
            return Vec::new();
        }
        self.phase = Phase::Opening;
        vec![Act::Play, Act::Open]
    }

    pub fn opened(&mut self) {
        self.has_opened = true;
    }

    /// A packet came.
    pub fn packet(&mut self) {
        if self.is_on() {
            self.phase = Phase::Playing;
        }
    }

    /// The server said why there is nothing to hear.
    pub fn told(&mut self, why: String) {
        if self.is_on() {
            self.phase = Phase::Silent(why);
        }
    }

    /// The connection ended, or never opened.
    pub fn closed(&mut self) -> Vec<Act> {
        if !self.is_on() {
            return Vec::new();
        }
        if !self.has_opened {
            self.failed += 1;
            if self.failed == FAILED_OPENS {
                return self.end(Phase::NoServer);
            }
        }
        self.phase = Phase::Lost;
        self.turn += 1;
        vec![Act::OpenAgain(self.turn)]
    }

    /// Whether the connection waited for in `turn` is still wanted.
    #[must_use]
    pub fn is_due(&self, turn: u32) -> bool {
        self.phase == Phase::Lost && turn == self.turn
    }

    fn end(&mut self, phase: Phase) -> Vec<Act> {
        self.phase = phase;
        vec![Act::Close, Act::Silence]
    }
}

/// How much louder the player makes the sound with its volume at `place`, 0 to
/// 1. A soft sound can be raised; the player's limiter keeps it whole.
#[must_use]
pub fn gain(place: f64) -> f64 {
    if place <= 0.0 {
        return 0.0;
    }
    let db = SOFTEST_DB + place.min(1.0) * (LOUDEST_DB - SOFTEST_DB);
    10f64.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: [Act; 2] = [Act::Close, Act::Silence];

    fn pressed() -> Listen {
        let mut listen = Listen::default();
        assert_eq!(listen.press(true), [Act::Play, Act::Open]);
        assert_eq!(*listen.phase(), Phase::Opening);
        listen
    }

    #[test]
    fn pressed_it_plays_and_pressed_again_it_ends() {
        let mut listen = pressed();
        listen.opened();
        assert!(listen.is_on());
        listen.packet();
        assert_eq!(*listen.phase(), Phase::Playing);
        assert_eq!(listen.press(true), END);
        assert_eq!(*listen.phase(), Phase::Off);
        // What still comes changes nothing.
        listen.packet();
        listen.told("off".into());
        assert_eq!(listen.closed(), []);
        assert_eq!(*listen.phase(), Phase::Off);
    }

    #[test]
    fn why_there_is_no_sound_is_said_until_there_is_one() {
        let mut listen = pressed();
        listen.told("the mixer is off".into());
        assert_eq!(*listen.phase(), Phase::Silent("the mixer is off".into()));
        assert!(listen.is_on());
        listen.packet();
        assert_eq!(*listen.phase(), Phase::Playing);
    }

    #[test]
    fn a_browser_that_cannot_play_is_told() {
        let mut listen = Listen::default();
        assert_eq!(listen.press(false), []);
        assert_eq!(*listen.phase(), Phase::CannotPlay);
        assert!(!listen.is_on());
    }

    #[test]
    fn a_connection_that_was_there_is_made_again_for_ever() {
        let mut listen = pressed();
        listen.opened();
        for _ in 0..3 * FAILED_OPENS {
            let again = listen.closed();
            let [Act::OpenAgain(turn)] = again[..] else {
                panic!("{again:?}");
            };
            assert_eq!(*listen.phase(), Phase::Lost);
            assert!(listen.is_due(turn));
            assert!(!listen.is_due(turn - 1));
        }
    }

    #[test]
    fn a_connection_that_never_opens_is_given_up() {
        let mut listen = pressed();
        for _ in 1..FAILED_OPENS {
            assert!(matches!(listen.closed()[..], [Act::OpenAgain(_)]));
        }
        assert_eq!(listen.closed(), END);
        assert_eq!(*listen.phase(), Phase::NoServer);
        // The key tries as often again.
        listen.press(true);
        assert!(matches!(listen.closed()[..], [Act::OpenAgain(_)]));
    }

    #[test]
    fn a_wait_ends_with_the_listening_it_belongs_to() {
        let mut listen = pressed();
        let [Act::OpenAgain(turn)] = listen.closed()[..] else {
            panic!("not opened again");
        };
        listen.press(true);
        assert!(!listen.is_due(turn));
        listen.press(true);
        assert!(!listen.is_due(turn));
        listen.closed();
        assert!(!listen.is_due(turn));
    }

    #[test]
    fn the_volume_goes_from_silence_to_louder_than_it_came() {
        assert_eq!(gain(0.0), 0.0);
        assert_eq!(gain(-1.0), 0.0);
        assert!((gain(VOLUME) - 1.0).abs() < 1e-9);
        assert!((gain(1.0) - 3.981).abs() < 1e-3);
        assert_eq!(gain(2.0), gain(1.0));
        assert!((gain(0.001) - 0.016).abs() < 1e-3);
    }
}
