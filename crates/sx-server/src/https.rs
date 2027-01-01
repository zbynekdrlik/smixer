//! The page under its public name, with a certificate of its own.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use serde::Deserialize;
use tokio::sync::watch;
use wstack_https::{Https, Store, Token};

/// The folder of the certificate and the token, in the one for the data.
const FOLDER: &str = "https";
/// A certificate that ends later can still be renewed by itself: it is tried
/// again for a month.
const SOON: u64 = 14 * 24 * 60 * 60;

/// The section `[server.https]`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// The public name of the page, such as `smixer.example.org`.
    pub name: String,
    /// Other programs of the computer can have their pages at the same one.
    #[serde(default = "usual_port")]
    pub port: u16,
}

fn usual_port() -> u16 {
    443
}

/// Keeps the token of Cloudflare by which the certificate is proven, sealed for
/// the user of the service.
///
/// # Errors
///
/// Fails when `input` has none, and when it cannot be written.
pub fn set_token(data: &Path, input: impl std::io::BufRead) -> Result<(), String> {
    Store::new(&data.join(FOLDER)).keep_token(&Token::read(input)?)
}

/// Serves `page` under its name until it is dropped, and tells how that goes.
pub(crate) async fn serve(
    section: Section,
    data: &Path,
    page: Router,
    told: watch::Sender<Option<Https>>,
) {
    let store = Store::new(&data.join(FOLDER));
    let site = wstack_https::Site {
        name: section.name,
        address: ([0, 0, 0, 0], section.port).into(),
        app: "smixer".into(),
        no_token: "there is no token of Cloudflare: `smixer-server token` takes it".into(),
    };
    let tell = move |https| {
        told.send_replace(Some(https));
    };
    match wstack_https::serve(site, store, page, tell).await {}
}

/// What somebody has to do something about, as the page does not open under its
/// name or soon will not.
pub(crate) fn trouble(https: &Https, now: SystemTime) -> Option<String> {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let error = https.error.as_ref()?;
    let lasts = https.until.is_some_and(|until| until > now + SOON);
    (!lasts).then(|| format!("https://{}: {error}", https.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_certificate_that_is_good_for_weeks_is_no_trouble() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let https = |until, error: Option<&str>| Https {
            name: "page.example.org".into(),
            until,
            error: error.map(Into::into),
        };
        let told = Some("https://page.example.org: no answer".to_owned());
        for (left, expected) in [(-1, &told), (SOON as i64, &told), (SOON as i64 + 1, &None)] {
            let until = 1_800_000_000_u64.saturating_add_signed(left);
            let https = https(Some(until), Some("no answer"));
            assert_eq!(&trouble(&https, now), expected, "{left}");
        }
        // It is being got for the first time.
        assert_eq!(trouble(&https(None, None), now), None);
        assert_eq!(trouble(&https(None, Some("no answer")), now), told);
    }
}
