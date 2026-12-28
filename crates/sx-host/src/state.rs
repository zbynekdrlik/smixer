//! A plug-in's settings, as it saved them itself.
//!
//! The plug-ins of the stream are built with JUCE, which wraps the settings in
//! Steinberg's old VST2 containers: a `VstW` header, then a `CcnK` chunk that
//! has the plug-in's code.

use serde::{Deserialize, Serialize};

/// Where the four-letter code of the plug-in stands, after the `CcnK` chunk's
/// name, length, kind and format, four bytes each.
const CODE: std::ops::Range<usize> = 32..36;
/// "VST" in hexadecimal: how the class ID of a VST3 plug-in begins that also
/// stands for a VST2 one, followed by that plug-in's code.
const VST2_CLASS: &str = "565354";

/// The settings of one plug-in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState(Vec<u8>);

impl SavedState {
    /// Takes the bytes a plug-in saved, which only that plug-in can judge: its
    /// loading fails when they are not its own.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Whether these can be the settings of the plug-in with the VST3 class ID
    /// `class`. Only a class ID that carries a VST2 code can tell; any other
    /// one is taken.
    #[must_use]
    pub fn belongs_to(&self, class: &str) -> bool {
        let class = class.to_ascii_uppercase();
        let Some(code) = class.strip_prefix(VST2_CLASS) else {
            return true;
        };
        let mine = self.0.get(CODE).unwrap_or_default();
        let mine: String = mine.iter().map(|byte| format!("{byte:02X}")).collect();
        mine.len() == 2 * CODE.len() && code.starts_with(&mine)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state with `settings` as the content of its chunk.
    fn state(settings: &[u8]) -> Vec<u8> {
        let mut bytes = b"VstW\0\0\0\x08\0\0\0\x01\0\0\0\0CcnK".to_vec();
        bytes.extend_from_slice(&(settings.len() as u32).to_be_bytes());
        bytes.extend_from_slice(settings);
        bytes
    }

    #[test]
    fn a_state_belongs_to_the_plug_in_whose_code_it_carries() {
        let saved = SavedState::new(state(b"FBCh\0\0\0\x02abCDthe settings"));
        assert!(saved.belongs_to("56535461624344736F6D65206E616D65"));
        assert!(saved.belongs_to("56535461624344736f6d65206e616d65"));
        assert!(!saved.belongs_to("56535461624345736F6D65206E616D65"));
        // Not a VST2 plug-in's class ID: nothing to compare.
        assert!(saved.belongs_to("0123456789ABCDEF0123456789ABCDEF"));
        // Too short to carry a code.
        let short = SavedState::new(state(b"FBCh"));
        assert!(!short.belongs_to("56535461624344736F6D65206E616D65"));
    }
}
