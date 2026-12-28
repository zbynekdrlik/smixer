//! What an engineer at the stream's fader would do, who knows what goes on in
//! the hall ([`hall`](crate::hall)). It is only told and written down: nothing
//! is turned. When it would do much for long, every page says so.

use std::sync::Arc;
use std::time::{Duration, Instant};

use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::{HallKind, HallView, SILENCE_DB};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::engine::Engine;
use crate::hall::Hall;

/// So often, in seconds, it is written down while it goes on.
const EVERY: u32 = 10;
/// The stream is far off when the rider would give it so many dB, and no more
/// under the second of them.
const FAR_DB: f64 = 4.0;
const NEAR_DB: f64 = 3.0;
/// So many seconds it is that before it is said: somebody may be at the fader
/// already.
const LONG: u32 = 60;
/// After a pause of so many seconds something else begins.
const PAUSE: u32 = 30;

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
    /// What a page is told of it.
    pub view: HallView,
}

struct Ride {
    rider: Rider,
    kind: Option<Kind>,
    /// Since the last line, in seconds.
    since: u32,
    /// What is led, also in a short pause, and for how many seconds there is one.
    led: Option<Kind>,
    paused: u32,
    /// For so many seconds of it the stream is far off.
    far: u32,
}

impl Ride {
    fn new(rider: Rider) -> Self {
        Self {
            rider,
            kind: None,
            since: 0,
            led: None,
            paused: 0,
            far: 0,
        }
    }

    /// What a page is told while the rider would give so much.
    fn view(&mut self, kind: Option<Kind>, gain_db: f64) -> HallView {
        if kind.is_some() {
            self.paused = 0;
            if kind != self.led {
                self.led = kind;
                self.far = 0;
            }
            let much = if self.far < LONG { FAR_DB } else { NEAR_DB };
            self.far = if gain_db.abs() < much {
                0
            } else {
                LONG.min(self.far + 1)
            };
        } else if self.led.is_some() {
            self.paused += 1;
            if self.paused > PAUSE {
                self.led = None;
                self.far = 0;
            }
        }
        HallView {
            kind: self.led.map(|kind| match kind {
                Kind::Speech => HallKind::Speech,
                Kind::Music => HallKind::Music,
            }),
            off_db: (self.far == LONG).then(|| gain_db.round() as i32),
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
            view: self.view(kind, gain_db),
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
    let mut off = None;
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
        if now.view.off_db.is_some() != off.is_some() {
            off = now.view.off_db;
            match off {
                Some(off_db) => tracing::warn!(?kind, off_db, "the stream is far off for long"),
                None => tracing::info!("the stream is not far off any more"),
            }
        }
        engine.tell_hall(now.view);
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

    /// What pages are told while the rider would give these gains.
    fn views(ride: &mut Ride, kind: Option<Kind>, gains: &[f64]) -> Vec<HallView> {
        gains.iter().map(|gain| ride.view(kind, *gain)).collect()
    }

    #[test]
    fn far_off_for_long_is_said_until_it_is_mended() {
        let mut ride = Ride::new(Rider::new(&usual()).unwrap());
        let speech = Some(Kind::Speech);
        // Nobody says it of a minute that was fine once.
        for gains in [[4.0; 59], [3.9; 59], [-4.0; 59]] {
            let all = views(&mut ride, speech, &gains);
            assert!(all.iter().all(|view| view.off_db.is_none()));
            ride.view(speech, 0.0);
        }
        let last = |views: &[HallView]| views.last().unwrap().off_db;
        for (gains, off) in [
            (&[-4.6; 60][..], Some(-5)),
            // The one that turns the fader sees what is still missing.
            (&[-3.4, -3.0], Some(-3)),
            (&[-2.9], None),
            (&[-3.4; 60], None),
            (&[9.4; 59], None),
            (&[9.4], Some(9)),
        ] {
            assert_eq!(last(&views(&mut ride, speech, gains)), off, "{gains:?}");
        }
        assert_eq!(ride.view(speech, 9.0).kind, Some(HallKind::Speech));
    }

    #[test]
    fn a_short_pause_does_not_end_it_and_another_sound_begins_anew() {
        let mut ride = Ride::new(Rider::new(&usual()).unwrap());
        assert_eq!(ride.view(None, 9.0), HallView::default());
        let far = |ride: &mut Ride, kind| views(ride, Some(kind), &[9.0; 60])[59];
        let speech = HallView {
            kind: Some(HallKind::Speech),
            off_db: Some(9),
        };
        assert_eq!(far(&mut ride, Kind::Speech), speech);
        for _ in 0..2 {
            // As long as a pause may be.
            let pause = views(&mut ride, None, &[9.0; 30]);
            assert!(pause.iter().all(|view| *view == speech));
            assert_eq!(ride.view(Some(Kind::Speech), 9.0), speech);
        }
        let music = ride.view(Some(Kind::Music), 9.0);
        assert_eq!((music.kind, music.off_db), (Some(HallKind::Music), None));
        assert_eq!(far(&mut ride, Kind::Music).off_db, Some(9));
        let pause = views(&mut ride, None, &[9.0; 31]);
        assert_eq!(pause[30], HallView::default());
        // Not even the same one goes on where it was.
        assert_eq!(ride.view(Some(Kind::Music), 9.0).off_db, None);
    }
}
