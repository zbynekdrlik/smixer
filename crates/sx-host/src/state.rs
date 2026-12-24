//! A plug-in's settings as Ableton Live keeps them in a set.
//!
//! Live stores the state a VST3 plug-in gave it, unchanged. The plug-ins of the
//! stream mix are built with JUCE, which wraps the settings in Steinberg's old
//! VST2 containers: a `VstW` header, then a `CcnK` chunk that names its own
//! length. That length tells a whole state from one cut off on its way here.

/// The `VstW` header: its name, its length after these two fields, a version
/// and a bypass flag, four bytes each, big-endian.
const WRAPPER: usize = 16;
/// The name and the length field of the `CcnK` chunk, not counted in it.
const CHUNK_HEAD: usize = 8;

/// The settings of one plug-in, checked to be whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedState(Vec<u8>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StateError {
    #[error("not the saved state of a JUCE plug-in")]
    NotJuce,
    #[error("the saved state is {found} bytes long, its header says {expected}")]
    Length { expected: usize, found: usize },
}

impl SavedState {
    /// Takes the state's bytes as they stand in the set.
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
        for bytes in [
            Vec::new(),
            b"VstW".to_vec(),
            b"VST3 a preset file, long enough to hold both headers".to_vec(),
            state(b"")[..22].to_vec(),
            other_chunk,
        ] {
            assert_eq!(SavedState::new(bytes), Err(StateError::NotJuce));
        }
    }
}
