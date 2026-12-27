//! What an engineer at the stream's fader would do, who knows what goes on in
//! the hall ([`hall`](crate::hall)). It is only told and written down: nothing
//! is turned.

use std::sync::Arc;
use std::time::{Duration, Instant};

use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::SILENCE_DB;
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::engine::Engine;
use crate::hall::Hall;

/// So often, in seconds, it is written down while it goes on.
const EVERY: u32 = 10;

/// Where speech and music belong in the stream, unless the site says otherwise:
/// as astack tried it on what the hall's history has of two services.
pub fn usual() -> RiderSettings {
    RiderSettings {
        speech: Range {
            from_lufs: -20.0,
            to_lufs: -18.0,
        },
        music: Range {
            from_lufs: -15.0,
            to_lufs: -12.5,
        },
        most_db: 12.0,
    }
}

/// What it would do now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Would {
    pub kind: Option<Kind>,
    /// How loud the stream is, in LUFS.
    pub loud: f64,
    /// The gain it would give it, in dB.
    pub gain_db: f64,
}

struct Ride {
    rider: Rider,
    kind: Option<Kind>,
    /// Since the last line, in seconds.
    since: u32,
}

impl Ride {
    fn new(rider: Rider) -> Self {
        Self {
            rider,
            kind: None,
            since: 0,
        }
    }

    /// Once a second. What it would do, and whether that is to be written down.
    fn second(&mut self, kind: Option<Kind>, loud: f64) -> (Would, bool) {
        let gain_db = self.rider.second(kind, loud);
        let is_other = kind != self.kind;
        self.kind = kind;
        self.since += 1;
        let is_told = is_other || kind.is_some() && self.since >= EVERY;
        if is_told {
            self.since = 0;
        }
        let would = Would {
            kind,
            loud,
            gain_db,
        };
        (would, is_told)
    }
}

/// Goes along for ever.
pub async fn along(
    engine: Arc<Engine>,
    hall: watch::Receiver<Hall>,
    rider: Rider,
    would: watch::Sender<Would>,
) {
    let mut ride = Ride::new(rider);
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        second.tick().await;
        let moment = Instant::now();
        let kind = hall.borrow().kind(moment);
        let loud = engine.stream_loud(moment).unwrap_or(SILENCE_DB);
        let (now, is_told) = ride.second(kind, loud.into());
        if is_told {
            let Would { loud, gain_db, .. } = now;
            tracing::info!(
                ?kind,
                loud,
                gain_db,
                then = loud + gain_db,
                "what a rider would do"
            );
        }
        would.send_replace(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_speaker_would_be_led_to_where_speech_belongs() {
        let mut ride = Ride::new(Rider::new(&usual()).unwrap());
        let mut told = Vec::new();
        let mut last = Would::default();
        for second in 0..60 {
            let (would, is_told) = ride.second(Some(Kind::Speech), -26.0);
            if is_told {
                told.push(second);
            }
            last = would;
        }
        let then = last.loud + last.gain_db;
        assert!((-20.0..=-18.0).contains(&then), "{last:?}");
        assert_eq!(told, [0, 10, 20, 30, 40, 50]);
        // In a pause it stays where it is, and says so once.
        let pause: Vec<_> = (0..30).map(|_| ride.second(None, -120.0)).collect();
        assert!(pause.iter().all(|(would, _)| would.gain_db == last.gain_db));
        assert_eq!(pause.iter().filter(|(_, is_told)| *is_told).count(), 1);
    }
}
