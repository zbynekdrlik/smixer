use serde::{Deserialize, Serialize};

/// Why a page that listens hears nothing; a text message on its WebSocket,
/// where each binary one is a packet of sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unheard {
    /// The engine does not run.
    NoEngine,
    /// The mixer is switched off.
    Off,
    /// It has no network yet.
    Starts,
    /// The engine is too old to be heard.
    Older,
    /// The mixer is on and sends nothing.
    Silent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_a_word() {
        let word = r#""no-engine""#;
        assert_eq!(serde_json::to_string(&Unheard::NoEngine).unwrap(), word);
        let read: Unheard = serde_json::from_str(word).unwrap();
        assert_eq!(read, Unheard::NoEngine);
    }
}
