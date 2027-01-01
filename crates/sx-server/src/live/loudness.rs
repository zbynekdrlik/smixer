//! How loud everything is, sent to fohmixer's hub as its loudness device in
//! Live sends it: one datagram for each sound, five times a second.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use fohmixer_proto::lufs::wire::{
    DeviceKind, FLOOR_TENTHS, LUFS_POLL_EVERY_MS, LUFS_TOP_TENTHS, NO_PARENT, Reading, encode,
};
use sx_proto::Loud;
use tokio::net::UdpSocket;
use tokio::time::{MissedTickBehavior, interval};

use super::Live;
use super::moment::tenths;
use super::set::{Meter, NAME};

/// In tenths of LUFS; the lowest there is for silence.
fn told(loud: Option<f32>) -> i16 {
    loud.map_or(FLOOR_TENTHS, tenths)
        .clamp(FLOOR_TENTHS, LUFS_TOP_TENTHS)
}

fn reading(meter: &Meter, loud: Loud) -> Reading {
    Reading {
        kind: DeviceKind::Lufs,
        device: meter.device as i32,
        version: concat!("v", env!("CARGO_PKG_VERSION")).into(),
        parents: [&meter.track, NAME, NO_PARENT, NO_PARENT].map(Into::into),
        first: told(loud.short_term),
        second: told(loud.voice),
        port: None,
    }
}

/// The address to send from to `hub`: of its kind, and of this computer alone
/// when the hub is on it.
fn own_address(hub: IpAddr) -> IpAddr {
    match hub {
        hub if hub.is_loopback() => hub,
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    }
}

/// Sends the loudness to `hub` as long as the mixer plays and a hub is connected
/// to it: one that talks to Live gets it from there.
///
/// # Errors
///
/// Fails when there is no socket to send from.
pub(super) async fn send(live: &Live, hub: SocketAddr) -> std::io::Result<()> {
    let socket = UdpSocket::bind((own_address(hub.ip()), 0)).await?;
    let mut round = interval(Duration::from_millis(LUFS_POLL_EVERY_MS));
    round.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut lost = false;
    loop {
        round.tick().await;
        // An old reading is worse than none: the hub shows that it is missing.
        let now = live.is_asked().then(|| live.now_for_sure());
        let Some((set, moment)) = now.flatten() else {
            continue;
        };
        let mut failed = None;
        for meter in &set.meters {
            let reading = reading(meter, moment.sound(meter.sound).loud);
            // Windows reports here that nobody took the one before.
            failed = socket
                .send_to(&encode(&reading), hub)
                .await
                .err()
                .or(failed);
        }
        if let Some(error) = &failed
            && !lost
        {
            tracing::warn!(%error, "fohmixer's hub does not take the loudness");
        }
        lost = failed.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::super::set::Sound;
    use super::*;

    #[test]
    fn a_reading_is_what_the_device_in_live_sends() {
        let meter = Meter {
            device: 41,
            track: "Hand one".into(),
            sound: Sound::Strip(0),
        };
        let loud = Loud {
            momentary: Some(-1.0),
            short_term: Some(-17.96),
            voice: Some(-14.2),
            words: Some(-13.1),
        };
        let datagram = encode(&reading(&meter, loud));
        let read = fohmixer_proto::lufs::wire::parse(&datagram).unwrap();
        assert_eq!(read.track_and_set(), Some(("Hand one", "smixer")));
        assert_eq!((read.kind, read.device), (DeviceKind::Lufs, 41));
        assert_eq!((read.first, read.second, read.port), (-180, -142, None));
        assert!(read.version.starts_with('v'));
    }

    #[test]
    fn it_is_sent_from_an_address_that_reaches_the_hub() {
        for (hub, own) in [
            ("127.0.0.1", "127.0.0.1"),
            ("::1", "::1"),
            ("192.0.2.1", "0.0.0.0"),
            ("2001:db8::1", "::"),
        ] {
            assert_eq!(own_address(hub.parse().unwrap()).to_string(), own);
        }
    }

    #[test]
    fn silence_is_the_lowest_and_nothing_is_louder_than_the_highest() {
        assert_eq!(told(None), -700);
        assert_eq!(told(Some(-88.0)), -700);
        assert_eq!(told(Some(3.0)), 0);
    }
}
