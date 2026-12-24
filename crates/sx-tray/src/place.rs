//! Where the page is.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

use serde::Deserialize;

/// What the site file's section `[server]` says of the page's address.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Place {
    port: u16,
    url: Option<String>,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            port: 8490,
            url: None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct File {
    server: Place,
}

impl Place {
    /// Reads it from a site file's text.
    ///
    /// # Errors
    ///
    /// Fails when the text is not TOML or says something else there.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str::<File>(text).map(|file| file.server)
    }

    /// The page on this computer.
    #[must_use]
    pub fn here(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    /// Where the page says how smixer is.
    #[must_use]
    pub fn status(&self) -> String {
        format!("{}api/status", self.here())
    }

    /// The page for other computers: its public address, or this computer's
    /// `address` in the network.
    #[must_use]
    pub fn everywhere(&self, address: Option<IpAddr>) -> String {
        match (&self.url, address) {
            (Some(url), _) => url.clone(),
            (None, Some(address)) => format!("http://{address}:{}/", self.port),
            (None, None) => self.here(),
        }
    }
}

/// The address this computer has in the network it reaches others by.
pub fn own_address() -> Option<IpAddr> {
    // No packet is sent: the system only chooses the way there.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_where_the_site_file_says() {
        let place =
            Place::parse("[mixer]\nrate = 1\n[server]\nport = 9000\nmachine = \"x\"").unwrap();
        assert_eq!(place.here(), "http://127.0.0.1:9000/");
        assert_eq!(place.status(), "http://127.0.0.1:9000/api/status");
        let address = IpAddr::from([10, 1, 2, 3]);
        assert_eq!(place.everywhere(Some(address)), "http://10.1.2.3:9000/");
        assert_eq!(place.everywhere(None), place.here());

        let named = Place::parse("[server]\nurl = \"https://mixer.example/\"").unwrap();
        assert_eq!(named.here(), "http://127.0.0.1:8490/");
        assert_eq!(named.everywhere(Some(address)), "https://mixer.example/");
        assert_eq!(Place::parse("").unwrap(), Place::default());
        Place::parse("[server]\nport = \"x\"").unwrap_err();
    }

    #[test]
    fn the_address_for_others_is_one_of_this_computer() {
        let address = own_address().unwrap();
        UdpSocket::bind((address, 0)).unwrap();
        assert!(!address.is_loopback());
    }
}
