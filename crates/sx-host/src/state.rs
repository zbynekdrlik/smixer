//! A plug-in's settings, as it saved them itself or as Ableton Live keeps them
//! in a set.
//!
//! Live stores the state a VST3 plug-in gave it, unchanged. The plug-ins of the
//! stream mix are built with JUCE, which wraps the settings in Steinberg's old
//! VST2 containers: a `VstW` header, then a `CcnK` chunk that names its own
//! length. That length tells a whole state from one cut off on its way here.

use serde::{Deserialize, Serialize};

/// The `VstW` header: its name, its length after these two fields, a version
/// and a bypass flag, four bytes each, big-endian.
const WRAPPER: usize = 16;
/// The name and the length field of the `CcnK` chunk, not counted in it.
const CHUNK_HEAD: usize = 8;

/// Where the four-letter code of the plug-in stands, after the `CcnK` chunk's
/// name, length, kind and format, four bytes each.
const CODE: std::ops::Range<usize> = 32..36;
/// "VST" in hexadecimal: how the class ID of a VST3 plug-in begins that also
/// stands for a VST2 one, followed by that plug-in's code.
const VST2_CLASS: &str = "565354";

/// The settings of one plug-in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState(Vec<u8>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StateError {
    #[error("not the saved state of a JUCE plug-in")]
    NotJuce,
    #[error("the saved state is {found} bytes long, its header says {expected}")]
    Length { expected: usize, found: usize },
}

impl SavedState {
    /// Takes the bytes a plug-in saved, which only that plug-in can judge: its
    /// loading fails when they are not its own. For a state on its way from a
    /// set, [`SavedState::new`] tells whether it arrived whole.
    #[must_use]
    pub fn raw(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Takes the state's bytes as they stand in a set.
    ///
    /// # Errors
    ///
    /// Fails for bytes in another container, and for a state that is cut off
    /// or has something after its end.
    pub fn new(bytes: Vec<u8>) -> Result<Self, StateError> {
        let chunk = bytes.get(WRAPPER..).ok_or(StateError::NotJuce)?;
        if !bytes.starts_with(b"VstW") || !chunk.starts_with(b"CcnK") {
            return Err(StateError::NotJuce);
        }
        let length: [u8; 4] = chunk
            .get(4..CHUNK_HEAD)
            .and_then(|field| field.try_into().ok())
            .ok_or(StateError::NotJuce)?;
        let expected = WRAPPER + CHUNK_HEAD + u32::from_be_bytes(length) as usize;
        if expected != bytes.len() {
            return Err(StateError::Length {
                expected,
                found: bytes.len(),
            });
        }
        Ok(Self(bytes))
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
    fn a_whole_state_keeps_its_bytes() {
        let bytes = state(b"FBCh and the settings");
        assert_eq!(SavedState::new(bytes.clone()).unwrap().as_bytes(), bytes);
    }

    #[test]
    fn a_state_from_the_plug_in_itself_needs_no_container() {
        assert_eq!(SavedState::raw(b"any".to_vec()).as_bytes(), b"any");
    }

    #[test]
    fn a_state_cut_off_is_refused_with_both_lengths() {
        let mut bytes = state(b"FBCh and the settings");
        bytes.pop();
        assert_eq!(
            SavedState::new(bytes),
            Err(StateError::Length {
                expected: 45,
                found: 44
            })
        );
    }

    #[test]
    fn bytes_after_the_end_are_refused() {
        let mut bytes = state(b"FBCh");
        bytes.push(0);
        assert_eq!(
            SavedState::new(bytes),
            Err(StateError::Length {
                expected: 28,
                found: 29
            })
        );
    }

    #[test]
    fn other_containers_are_refused() {
        let mut other_chunk = state(b"FBCh");
        other_chunk[16] = b'X';
        let mut other_wrapper = state(b"FBCh");
        other_wrapper[0] = b'X';
        for bytes in [
            Vec::new(),
            b"VstW".to_vec(),
            b"VST3 a preset file, long enough to hold both headers".to_vec(),
            state(b"")[..22].to_vec(),
            other_chunk,
            other_wrapper,
        ] {
            assert_eq!(SavedState::new(bytes), Err(StateError::NotJuce));
        }
    }

    #[test]
    fn a_state_belongs_to_the_plug_in_whose_code_it_carries() {
        let saved = SavedState::new(state(b"FBCh\0\0\0\x02abCDthe settings")).unwrap();
        assert!(saved.belongs_to("56535461624344736F6D65206E616D65"));
        assert!(saved.belongs_to("56535461624344736f6d65206e616d65"));
        assert!(!saved.belongs_to("56535461624345736F6D65206E616D65"));
        // Not a VST2 plug-in's class ID: nothing to compare.
        assert!(saved.belongs_to("0123456789ABCDEF0123456789ABCDEF"));
        // Too short to carry a code.
        let short = SavedState::new(state(b"FBCh")).unwrap();
        assert!(!short.belongs_to("56535461624344736F6D65206E616D65"));
    }
}
