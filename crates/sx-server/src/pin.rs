//! The page's one PIN. Logging in with it is `wstack-login`'s.

use std::io::{self, ErrorKind};
use std::path::Path;

use wstack_login::{PinError, Pins};

/// Whoever knows the PIN may do everything, so it is nobody's in particular.
pub const WHOSE: &str = "everybody";
/// Where the PIN's hash was until 0.11, alone in a file.
const BEFORE: &str = "pin";

/// Makes the PIN in `line` the one that opens the page and ends every login.
/// `data` is the server's folder.
///
/// # Errors
///
/// Fails when it is no PIN and when it cannot be written.
pub fn set_pin(data: &Path, line: &str) -> Result<(), PinError> {
    // Windows PowerShell puts a byte order mark before what it hands over, when
    // its console is set to UTF-8.
    let pin = line.trim_start_matches('\u{feff}').trim();
    Pins::new(data, None).set(WHOSE, pin)?;
    match std::fs::remove_file(data.join(BEFORE)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Lets the PIN of a version up to 0.11 stay the PIN. Its file is left where it
/// is until another PIN is set: that version may be put back.
pub fn take_over(data: &Path) -> io::Result<()> {
    let now = data.join("pins.json");
    if now.try_exists()? {
        return Ok(());
    }
    let hash = match std::fs::read_to_string(data.join(BEFORE)) {
        Ok(hash) => hash,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let hashes = serde_json::json!({ WHOSE: hash.trim() }).to_string();
    let new = data.join("pins.new");
    std::fs::write(&new, hashes)?;
    std::fs::rename(new, now)?;
    tracing::info!("the PIN of the version before is taken over");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "2468", as smixer 0.11 kept it.
    const OLD: &str = "$argon2id$v=19$m=19456,t=2,p=1$cIbgD81mgMbhR7NQR6t4/g$XK7WAepmSdgNdquNSFXMgizWu5lE4esyA1vxJTCbezU";

    #[test]
    fn the_pin_of_before_stays_until_there_is_another() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let is = |pin| Pins::new(data, None).is_of(WHOSE, pin).unwrap();
        take_over(data).unwrap();
        assert!(!data.join("pins.json").exists(), "there was none");

        std::fs::write(data.join(BEFORE), format!("{OLD}\n")).unwrap();
        take_over(data).unwrap();
        assert!(is("2468") && !is("2469"));

        // A byte order mark and the end of the line are no part of it.
        set_pin(data, "\u{feff}1357\r\n").unwrap();
        assert!(is("1357") && !is("2468"));
        assert!(!data.join(BEFORE).exists());
        std::fs::write(data.join(BEFORE), OLD).unwrap();
        take_over(data).unwrap();
        assert!(is("1357"), "the older one does not come back");
    }

    #[test]
    fn what_cannot_be_read_or_removed_is_told() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(BEFORE)).unwrap();
        assert!(take_over(folder.path()).is_err());
        assert!(matches!(
            set_pin(folder.path(), "2468"),
            Err(PinError::File(_))
        ));
        assert!(matches!(
            set_pin(folder.path(), "12"),
            Err(PinError::Digits)
        ));
    }
}
