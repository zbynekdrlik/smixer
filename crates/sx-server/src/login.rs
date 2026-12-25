//! Who may use the page: whoever knows the PIN.
//!
//! The PIN is kept as an argon2id hash, a login as a random value in the
//! browser's cookie and its hash here, on disk, so that a new version of the
//! server logs nobody out. Guessing is slowed down as fohmixer and iemmixer do
//! it: a few mistakes are free, then every one costs twice the time of the one
//! before, and nobody is ever locked out.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::lock;

/// Mistakes in a row that cost nothing.
const FREE: u32 = 3;
/// The longest wait after a mistake.
const LONGEST: Duration = Duration::from_secs(60);
/// Mistakes are forgotten after this long without another.
const FORGET: Duration = Duration::from_secs(15 * 60);
/// Mistakes of everyone together within [`FORGET`] before everyone waits.
const TOGETHER: u32 = 30;
/// How long everyone waits then.
const ALL_WAIT: Duration = Duration::from_secs(5);
/// Addresses whose mistakes are remembered.
const ADDRESSES: usize = 1_000;
/// Days after which a login that nobody used ends.
const DAYS: u64 = 90;
/// Logins at the same time; the one unused longest gives way.
const LOGINS: usize = 200;

/// Why a PIN cannot be set.
#[derive(Debug, thiserror::Error)]
pub enum PinError {
    #[error("a PIN has 4 to 12 digits")]
    Digits,
    #[error("{0}")]
    Hash(argon2::password_hash::Error),
    #[error(transparent)]
    File(#[from] std::io::Error),
}

/// Why somebody is not let in.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The PIN is wrong.
    Wrong,
    /// There is no PIN yet.
    NoPin,
    /// Too many mistakes: not before this long.
    Wait(Duration),
}

/// Makes `pin` the one that opens the page and ends every login. `data` is the
/// server's folder.
///
/// # Errors
///
/// Fails when it is no PIN and when it cannot be written.
pub fn set_pin(data: &Path, pin: &str) -> Result<(), PinError> {
    // Windows PowerShell puts a byte order mark before what it hands over, when
    // its console is set to UTF-8.
    let pin = pin.trim_start_matches('\u{feff}').trim();
    if !(4..=12).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PinError::Digits);
    }
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default().hash_password(pin.as_bytes(), &salt);
    let hash = hash.map_err(PinError::Hash)?.to_string();
    std::fs::create_dir_all(data)?;
    write(&data.join("pin"), hash.as_bytes())?;
    Ok(())
}

/// Writes a file whole or not at all.
fn write(file: &Path, content: &[u8]) -> std::io::Result<()> {
    let new = file.with_extension("new");
    std::fs::write(&new, content)?;
    std::fs::rename(new, file)
}

#[derive(Clone, Copy)]
struct Mistakes {
    count: u32,
    last: Instant,
}

impl Mistakes {
    fn fresh(self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) < FORGET
    }

    fn add(before: Option<&Self>, now: Instant) -> Self {
        let count = before.filter(|m| m.fresh(now)).map_or(0, |m| m.count);
        Self {
            count: count.saturating_add(1),
            last: now,
        }
    }

    /// What is left of a wait of `wait` after the last one.
    fn rest(self, now: Instant, wait: Duration) -> Duration {
        wait.saturating_sub(now.saturating_duration_since(self.last))
    }
}

/// How long to wait after so many mistakes in a row.
fn wait(mistakes: u32) -> Duration {
    match mistakes.checked_sub(FREE) {
        None => Duration::ZERO,
        Some(more) => Duration::from_secs(1u64.checked_shl(more).unwrap_or(u64::MAX)).min(LONGEST),
    }
}

/// Counts mistakes and says who has to wait.
#[derive(Default)]
struct Guard {
    each: HashMap<IpAddr, Mistakes>,
    all: Option<Mistakes>,
}

impl Guard {
    fn rest(&self, from: IpAddr, now: Instant) -> Duration {
        let each = self.each.get(&from).filter(|m| m.fresh(now));
        let each = each.map_or(Duration::ZERO, |m| m.rest(now, wait(m.count)));
        let all = self.all.filter(|m| m.fresh(now) && m.count > TOGETHER);
        each.max(all.map_or(Duration::ZERO, |m| m.rest(now, ALL_WAIT)))
    }

    fn mistake(&mut self, from: IpAddr, now: Instant) {
        if self.each.len() >= ADDRESSES {
            self.each.retain(|_, mistakes| mistakes.fresh(now));
        }
        if self.each.len() >= ADDRESSES {
            // Everyone's count still slows whoever has so many addresses.
            self.each.clear();
        }
        self.each
            .insert(from, Mistakes::add(self.each.get(&from), now));
        self.all = Some(Mistakes::add(self.all.as_ref(), now));
    }

    fn right(&mut self, from: IpAddr) {
        self.each.remove(&from);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// The day it was used last.
    day: u64,
    /// Which PIN it was made with: another PIN ends it.
    pin: String,
}

impl Kept {
    fn is_good(&self, today: u64, pin: &str) -> bool {
        self.day.saturating_add(DAYS) >= today && self.pin == pin
    }
}

/// The logins, by the hash of each one's value.
type Logins = BTreeMap<String, Kept>;

pub struct Login {
    data: PathBuf,
    logins: Mutex<Logins>,
    guard: Mutex<Guard>,
    /// One PIN is looked at a time: each takes 19 MiB and some milliseconds.
    looking: Mutex<()>,
}

fn today() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs() / 86_400
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Login {
    /// The logins kept in the folder `data`.
    pub fn open(data: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(data)?;
        let logins = match std::fs::read(data.join("logins.json")) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "the logins cannot be read, everybody logs in again");
                Logins::new()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Logins::new(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            data: data.to_path_buf(),
            logins: Mutex::new(logins),
            guard: Mutex::default(),
            looking: Mutex::default(),
        })
    }

    /// The PIN's hash. Read every time, so that a new PIN counts at once.
    fn pin(&self) -> Option<String> {
        std::fs::read_to_string(self.data.join("pin")).ok()
    }

    /// Whether a PIN was set.
    pub fn has_pin(&self) -> bool {
        self.pin().is_some()
    }

    /// Lets somebody in who knows the PIN: the value for the cookie. It takes
    /// some milliseconds on purpose.
    pub fn enter(&self, from: IpAddr, pin: &str) -> Result<String, Refusal> {
        let from = from.to_canonical();
        let hash = self.pin().ok_or(Refusal::NoPin)?;
        let _one = lock(&self.looking);
        let rest = lock(&self.guard).rest(from, Instant::now());
        if !rest.is_zero() {
            return Err(Refusal::Wait(rest));
        }
        let argon2 = Argon2::default();
        let right = PasswordHash::new(hash.trim())
            .is_ok_and(|hash| argon2.verify_password(pin.as_bytes(), &hash).is_ok());
        if !right {
            lock(&self.guard).mistake(from, Instant::now());
            tracing::warn!(%from, "a wrong PIN");
            return Err(Refusal::Wrong);
        }
        lock(&self.guard).right(from);
        let mut value = [0; 32];
        OsRng.fill_bytes(&mut value);
        let value = hex(&value);
        self.change(|logins| {
            while logins.len() >= LOGINS {
                let oldest = logins.iter().min_by_key(|(_, kept)| kept.day);
                let Some(oldest) = oldest.map(|(login, _)| login.clone()) else {
                    break;
                };
                logins.remove(&oldest);
            }
            let kept = Kept {
                day: today(),
                pin: hash_of(&hash),
            };
            logins.insert(hash_of(&value), kept);
        });
        tracing::info!(%from, "logged in");
        Ok(value)
    }

    /// Whether the cookie's value is that of a login.
    pub fn is_in(&self, value: &str) -> bool {
        self.is_in_on(value, today())
    }

    fn is_in_on(&self, value: &str, today: u64) -> bool {
        let Some(pin) = self.pin().map(|pin| hash_of(&pin)) else {
            return false;
        };
        let login = hash_of(value);
        let kept = lock(&self.logins).get(&login).cloned();
        let Some(kept) = kept.filter(|kept| kept.is_good(today, &pin)) else {
            return false;
        };
        if kept.day < today {
            self.change(|logins| {
                logins.retain(|_, kept| kept.is_good(today, &pin));
                logins.insert(login, Kept { day: today, pin });
            });
        }
        true
    }

    pub fn leave(&self, value: &str) {
        self.change(|logins| {
            logins.remove(&hash_of(value));
        });
    }

    fn change(&self, change: impl FnOnce(&mut Logins)) {
        let mut logins = lock(&self.logins);
        change(&mut logins);
        let text = serde_json::to_vec(&*logins).unwrap_or_default();
        if let Err(error) = write(&self.data.join("logins.json"), &text) {
            tracing::error!(%error, "a login is not kept over a restart");
        }
    }
}

fn hash_of(value: &str) -> String {
    hex(&Sha256::digest(value.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1));
    const OTHER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 2));

    #[test]
    fn who_knows_the_pin_is_in_until_he_leaves_or_the_pin_changes() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path().join("server");
        let login = Login::open(&data).unwrap();
        assert!(!login.has_pin());
        assert_eq!(login.enter(HOME, "123456"), Err(Refusal::NoPin));
        for wrong in ["123", "1234567890123", "12a4", "", "１２３４"] {
            assert!(matches!(set_pin(&data, wrong), Err(PinError::Digits)));
        }
        // As Windows PowerShell hands it over: a mark before it, a line's end
        // behind it.
        set_pin(&data, "\u{feff}123456\r\n").unwrap();
        assert!(login.has_pin());
        // As OWASP wants it at least.
        let kept = std::fs::read_to_string(data.join("pin")).unwrap();
        assert!(
            kept.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{kept}"
        );
        assert_eq!(login.enter(HOME, "123457"), Err(Refusal::Wrong));
        let value = login.enter(HOME, "123456").unwrap();
        assert_eq!(value.len(), 64);
        assert!(login.is_in(&value));
        assert!(!login.is_in(""));
        assert!(
            !login.is_in(&hash_of(&value)),
            "what is on disk opens nothing"
        );
        for file in ["pin", "logins.json"] {
            let kept = std::fs::read_to_string(data.join(file)).unwrap();
            assert!(!kept.contains(&value) && !kept.contains("123456"));
        }

        // A new server knows it, until somebody leaves.
        let again = Login::open(&data).unwrap();
        assert!(again.is_in(&value));
        again.leave(&value);
        assert!(!again.is_in(&value));

        let value = again.enter(HOME, "123456").unwrap();
        set_pin(&data, "6543").unwrap();
        assert!(!again.is_in(&value), "another PIN ends it at once");
        assert_eq!(again.enter(HOME, "123456"), Err(Refusal::Wrong));
        again.enter(HOME, "6543").unwrap();
    }

    #[test]
    fn a_login_nobody_uses_ends() {
        let folder = tempfile::tempdir().unwrap();
        set_pin(folder.path(), "1234").unwrap();
        let login = Login::open(folder.path()).unwrap();
        let value = login.enter(HOME, "1234").unwrap();
        let day = today();
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        assert_eq!(day, since.as_secs().div_euclid(86_400));
        // It is written down once a day.
        let file = folder.path().join("logins.json");
        std::fs::remove_file(&file).unwrap();
        assert!(login.is_in_on(&value, day) && !file.exists());
        assert!(login.is_in_on(&value, day + 90) && file.exists());
        assert!(login.is_in_on(&value, day + 180), "it was used in between");
        assert!(!login.is_in_on(&value, day + 271));
    }

    #[test]
    fn the_oldest_login_gives_way() {
        let folder = tempfile::tempdir().unwrap();
        set_pin(folder.path(), "1234").unwrap();
        let kept = |n| Kept {
            day: today() - n,
            pin: String::new(),
        };
        let old: Logins = (0..200).map(|n| (format!("{n:03}"), kept(n))).collect();
        let text = serde_json::to_vec(&old).unwrap();
        std::fs::write(folder.path().join("logins.json"), text).unwrap();
        let login = Login::open(folder.path()).unwrap();
        login.enter(HOME, "1234").unwrap();
        let logins = lock(&login.logins);
        assert_eq!(logins.len(), 200);
        assert!(!logins.contains_key("199") && logins.contains_key("198"));
    }

    #[test]
    fn guessing_takes_longer_and_longer() {
        let waits = [0, 1, 2, 3, 4, 5, 8, 9, 40, 100].map(|n| wait(n).as_secs());
        assert_eq!(waits, [0, 0, 0, 1, 2, 4, 32, 60, 60, 60]);
        let mut guard = Guard::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for _ in 0..4 {
            guard.mistake(HOME, start);
        }
        assert_eq!(guard.rest(HOME, at(500)), Duration::from_millis(1_500));
        assert_eq!(guard.rest(HOME, at(2_000)), Duration::ZERO);
        assert_eq!(guard.rest(OTHER, start), Duration::ZERO, "others may");
        guard.right(HOME);
        assert_eq!(guard.rest(HOME, start), Duration::ZERO);

        // After a quarter of an hour it begins anew.
        let minutes = |m: u64| start + Duration::from_secs(60 * m);
        for _ in 0..4 {
            guard.mistake(HOME, start);
        }
        guard.mistake(HOME, minutes(14));
        assert_eq!(guard.rest(HOME, minutes(14)), wait(5));
        guard.mistake(HOME, minutes(14 + 15));
        assert_eq!(guard.rest(HOME, minutes(14 + 15)), Duration::ZERO);
    }

    #[test]
    fn many_addresses_do_not_help() {
        let mut guard = Guard::default();
        let start = Instant::now();
        let address = |n: u32| IpAddr::V4(n.into());
        for n in 0..30 {
            guard.mistake(address(n), start);
        }
        assert_eq!(guard.rest(OTHER, start), Duration::ZERO);
        guard.mistake(address(30), start);
        assert_eq!(guard.rest(OTHER, start), ALL_WAIT);
        assert_eq!(guard.rest(OTHER, start + ALL_WAIT), Duration::ZERO);
        for n in 0..5_000 {
            guard.mistake(address(n), start);
        }
        assert!(guard.each.len() <= ADDRESSES);

        // The old ones make room, and only they.
        let mut guard = Guard::default();
        for n in 1..999 {
            guard.mistake(address(n), start);
        }
        for later in [HOME, address(999)] {
            guard.mistake(later, start + Duration::from_secs(60));
        }
        assert_eq!(guard.each.len(), ADDRESSES);
        guard.mistake(OTHER, start + FORGET);
        assert_eq!(guard.each.len(), 3);
    }

    #[test]
    fn logins_that_are_there_and_cannot_be_read_are_an_error() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("logins.json")).unwrap();
        assert!(Login::open(folder.path()).is_err());
    }

    #[test]
    fn a_wrong_guess_is_followed_by_a_wait() {
        let folder = tempfile::tempdir().unwrap();
        set_pin(folder.path(), "1234").unwrap();
        let login = Login::open(folder.path()).unwrap();
        for _ in 0..3 {
            assert_eq!(login.enter(HOME, "0000"), Err(Refusal::Wrong));
        }
        // Also with the right one: otherwise the wait would tell which it is.
        let refused = login.enter(HOME, "1234").unwrap_err();
        assert!(matches!(refused, Refusal::Wait(rest) if rest <= Duration::from_secs(1)));
    }
}
