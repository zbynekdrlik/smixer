//! The page under its public name, with a certificate of its own.

use std::path::Path;

use axum::Router;
use serde::Deserialize;
use tokio::sync::watch;
use wstack_https::{Https, Store, Token};

/// The folder of the certificate and the token, in the one for the data.
const FOLDER: &str = "https";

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

/// What is wrong with it: nobody gets in under the name, or there is no newer
/// certificate, for which there are weeks left at first.
pub(crate) fn trouble(https: &Https) -> Option<String> {
    let error = https.error.as_ref()?;
    Some(format!("https://{}: {error}", https.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_is_wrong_is_told() {
        let https = |until, error: Option<&str>| Https {
            name: "page.example.org".into(),
            until,
            error: error.map(Into::into),
        };
        // The port can be another program's also while the certificate is good.
        for until in [None, Some(0), Some(u64::MAX)] {
            let told = Some("https://page.example.org: the port is taken".to_owned());
            assert_eq!(trouble(&https(until, Some("the port is taken"))), told);
            // Without an error it is well, or being got for the first time.
            assert_eq!(trouble(&https(until, None)), None);
        }
    }
}
