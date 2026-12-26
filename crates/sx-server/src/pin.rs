//! The page's one PIN. Logging in with it is `wstack-login`'s.

use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::time::SystemTime;

use sx_proto::PIN_DIGITS;
use wstack_login::Pins;

/// Whoever knows the PIN may do everything, so it is nobody's in particular.
pub const WHOSE: &str = "everybody";
/// Where `wstack-login` keeps the PIN's hash.
const NOW: &str = "pins.json";
/// Where the PIN's hash was until 0.11, alone in a file.
const BEFORE: &str = "pin";

/// Why a PIN cannot be set.
#[derive(Debug, thiserror::Error)]
pub enum PinError {
    #[error("the PIN has {PIN_DIGITS} digits")]
    Digits,
    #[error(transparent)]
    Login(#[from] wstack_login::PinError),
    #[error(transparent)]
    File(#[from] io::Error),
}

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
    if pin.len() != PIN_DIGITS || !pin.bytes().all(|digit| digit.is_ascii_digit()) {
        return Err(PinError::Digits);
    }
    put_aside(data)?;
    Pins::new(data, None).set(WHOSE, pin)?;
    match std::fs::remove_file(data.join(BEFORE)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Makes the PIN's file ready for the login. A damaged one goes aside: nobody
/// can log in then, but smixer runs, and a new PIN can be set.
///
/// The PIN of a version up to 0.11 stays the PIN, also one that was set while
/// such a version was back for some time. Its file is left where it is until
/// another PIN is set: that version may be put back.
pub fn make_ready(data: &Path) -> io::Result<()> {
    put_aside(data)?;
    let (before, now) = (data.join(BEFORE), data.join(NOW));
    let Some(set) = changed(&before)? else {
        return Ok(());
    };
    if changed(&now)?.is_some_and(|now| now >= set) {
        return Ok(());
    }
    let hash = std::fs::read(&before)?;
    let hash = String::from_utf8_lossy(&hash);
    let hash = hash.trim();
    if !hash.starts_with("$argon2id$") {
        tracing::warn!("the PIN of the version before is damaged and not taken over");
        return Ok(());
    }
    let new = data.join("pins.new");
    let mut file = File::create(&new)?;
    file.set_permissions(std::fs::metadata(&before)?.permissions())?;
    file.write_all(serde_json::json!({ WHOSE: hash }).to_string().as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(new, now)?;
    tracing::info!("the PIN of the version before is taken over");
    Ok(())
}

/// The library opens no file that it does not understand, and writes over none:
/// it would take the PINs of others with it. Here there is only the one.
fn put_aside(data: &Path) -> io::Result<()> {
    match Pins::new(data, None).names() {
        Err(error) if error.kind() == ErrorKind::InvalidData => {
            // What is wrong stays untold: it can name a PIN somebody wrote there.
            tracing::error!("the file of the PIN is damaged: it is pins.damaged now");
            std::fs::rename(data.join(NOW), data.join("pins.damaged"))
        }
        others => others.map(drop),
    }
}

/// When `file` was written, if it is there.
fn changed(file: &Path) -> io::Result<Option<SystemTime>> {
    match std::fs::metadata(file) {
        Ok(about) => about.modified().map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// "2468", as smixer 0.11 kept it.
    const OLD: &str = "$argon2id$v=19$m=19456,t=2,p=1$cIbgD81mgMbhR7NQR6t4/g$XK7WAepmSdgNdquNSFXMgizWu5lE4esyA1vxJTCbezU";

    #[test]
    fn the_pin_of_before_stays_until_there_is_another() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let is = |pin| Pins::new(data, None).is_of(WHOSE, pin).unwrap();
        make_ready(data).unwrap();
        assert!(!data.join("pins.json").exists(), "there was none");

        std::fs::write(data.join(BEFORE), format!("{OLD}\n")).unwrap();
        make_ready(data).unwrap();
        assert!(is("2468") && !is("2469"));

        // A byte order mark and the end of the line are no part of it.
        set_pin(data, "\u{feff}1357\r\n").unwrap();
        assert!(is("1357") && !is("2468"));
        assert!(!data.join(BEFORE).exists());
        make_ready(data).unwrap();
        assert!(is("1357"));
    }

    /// `file` in `data` with this in it, written so many seconds from now.
    fn written(data: &Path, file: &str, content: &[u8], later: i64) {
        let mut open = File::create(data.join(file)).unwrap();
        open.write_all(content).unwrap();
        let by = Duration::from_secs(later.unsigned_abs());
        let now = SystemTime::now();
        let then = if later < 0 { now - by } else { now + by };
        open.set_modified(then).unwrap();
    }

    #[test]
    fn a_pin_set_while_the_version_before_was_back_is_the_pin() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let is = |pin| Pins::new(data, None).is_of(WHOSE, pin).unwrap();
        set_pin(data, "1357").unwrap();
        written(data, BEFORE, OLD.as_bytes(), -60);
        make_ready(data).unwrap();
        assert!(is("1357"), "the older one does not come back");
        written(data, BEFORE, OLD.as_bytes(), 60);
        make_ready(data).unwrap();
        assert!(is("2468") && !is("1357"));
    }

    #[test]
    fn a_damaged_file_lets_nobody_in_and_does_not_stop_the_server() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let names = || Pins::new(data, None).names().unwrap();
        // As a computer leaves it whose power went away.
        written(data, BEFORE, &[0; 97], 0);
        make_ready(data).unwrap();
        assert!(names().is_empty() && !data.join("pins.json").exists());

        written(data, "pins.json", &[0; 97], 0);
        make_ready(data).unwrap();
        assert!(names().is_empty());
        assert_eq!(std::fs::read(data.join("pins.damaged")).unwrap(), [0; 97]);

        written(data, "pins.json", b"{\"everybody\": 2468}", 0);
        set_pin(data, "1357").unwrap();
        assert_eq!(names(), [WHOSE]);
    }

    /// The page tries a PIN with its fourth digit: nobody could type a longer one.
    #[test]
    fn a_pin_has_as_many_digits_as_the_page_takes() {
        let folder = tempfile::tempdir().unwrap();
        for wrong in ["135", "13579", "13a7", ""] {
            assert!(set_pin(folder.path(), wrong).is_err(), "{wrong}");
        }
        assert_eq!(Pins::new(folder.path(), None).names().unwrap().len(), 0);
        set_pin(folder.path(), "1357").unwrap();
    }

    #[test]
    fn what_cannot_be_read_or_removed_is_told() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(BEFORE)).unwrap();
        assert!(make_ready(folder.path()).is_err());
        assert!(matches!(
            set_pin(folder.path(), "2468"),
            Err(PinError::File(_))
        ));
        assert!(matches!(
            set_pin(folder.path(), "12"),
            Err(PinError::Digits)
        ));
    }

    #[test]
    fn what_cannot_be_read_is_told_and_stays_where_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let pins = folder.path().join(NOW);
        std::fs::create_dir(&pins).unwrap();
        assert!(make_ready(folder.path()).is_err());
        assert!(pins.is_dir());
        // No system has a file of such a name, and none says that it is missing.
        assert!(changed(Path::new("a\0b")).is_err());
    }
}
