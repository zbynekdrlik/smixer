//! How a device is, in words and numbers of our own.

use dlink::{KeptState, Link, Phase};
use dstack::stream::PumpView;
use serde::{Deserialize, Serialize};

#[cfg(doc)]
use dlink::Block;

use super::Arrivals;
use crate::site::{Section, Source};

/// A source is taken as gone after this part of a second without a frame.
const GONE: u64 = 10;

/// What the network takes of the way from a source to a receiver of ours, in
/// frames. Sound is stamped on the network's media clock where it is sent, and
/// a block's [`Block::start`] is on that clock too. For a processor that adds
/// no delay itself:
///
/// - a frame of channel `c` stamped `t` is in the block that starts at
///   `t + later[c]`, and in the processor's hands `receive` after the block's
///   start, at the earliest;
/// - what the processor puts out for it is stamped
///   `t + later[c] + receive + send`.
///
/// So [`NetworkTime::received`] and `send` are what a mixer takes off the delay
/// it is to have from stamp to stamp. A receiver of our output adds its own
/// latency, as it would for any sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkTime {
    /// From a block's start to the block in the processor's hands.
    pub receive: u64,
    /// Per receive channel, how much later than the others its sound comes in:
    /// whole blocks, for a source whose own latency is above ours, else 0.
    pub later: Vec<u64>,
    /// From the block in the processor's hands to its output's stamp.
    pub send: u64,
}

impl NetworkTime {
    /// Per receive channel, from its stamp to the processor's hands.
    pub fn received(&self) -> impl Iterator<Item = u64> {
        self.later.iter().map(|later| later + self.receive)
    }
}

/// How the device and its channels are ([`Device::status`](super::Device::status)).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub name: String,
    pub rate: u32,
    pub state: State,
    /// How often the device has been started: above 1, it was gone meanwhile.
    pub starts: u64,
    /// Why the last start failed or the device ended last.
    pub error: Option<String>,
    /// Another program has the control ports of its slot, so it has others. A
    /// program whose ports are fixed may find them taken by it.
    pub other_ports: bool,
    /// `None` while the device does not run.
    pub clock: Option<Clock>,
    pub receive: Vec<Receiving>,
    pub transmit: Vec<Transmitting>,
    pub blocks: Blocks,
    pub network: Option<NetworkTime>,
}

impl Status {
    /// The status of `section`'s device by what is known of it: from its
    /// keeper, from the device itself, which there is only while it runs, and
    /// from its sound thread.
    pub(super) fn of(
        section: &Section,
        kept: KeptState,
        live: Option<Live>,
        arrivals: &Arrivals,
        network: Option<NetworkTime>,
    ) -> Status {
        Status {
            name: section.name.clone(),
            rate: section.rate,
            state: match kept.phase {
                Phase::Waiting => State::Waiting,
                Phase::Running => State::Running,
                Phase::Retrying => State::Retrying,
            },
            starts: kept.starts,
            error: kept.last_error,
            other_ports: false,
            clock: live.as_ref().map(|live| live.clock.clone()),
            receive: (section.receive.iter().enumerate())
                .map(|(channel, asked)| {
                    // Until it runs, it will subscribe to what the section says.
                    let received = match &live {
                        Some(live) => live.received.get(channel).cloned().unwrap_or_default(),
                        None => Received {
                            source: asked.source.clone(),
                            ..Received::default()
                        },
                    };
                    Receiving {
                        label: asked.label.clone(),
                        source: received.source,
                        receiving: live.is_some()
                            && arrivals.quiet(channel) < u64::from(section.rate) / GONE,
                        subscription: received.subscription,
                        frames: received.frames,
                        lost: received.lost,
                        late: received.late,
                    }
                })
                .collect(),
            transmit: (section.transmit.iter().enumerate())
                .map(|(channel, asked)| Transmitting {
                    label: asked.label.clone(),
                    receivers: live.as_ref().map_or(0, |live| live.receivers(channel)),
                })
                .collect(),
            blocks: live.map(|live| live.blocks).unwrap_or_default(),
            network,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The interface or its address is not there yet.
    Waiting,
    Running,
    /// The start failed and is tried again.
    Retrying,
}

/// The network's media clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Clock {
    /// Without a clock nothing is received or sent.
    pub ready: bool,
    /// Where it comes from: `internal` (followed by this program), `service`
    /// (dsync on this computer), `none`, or `system` (a test run).
    pub source: String,
    /// It runs on without having heard the network's clock lately.
    pub holdover: bool,
    /// How often it was set anew.
    pub re_anchors: u32,
}

/// A receive channel. The counts are frames since the device's last start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receiving {
    pub label: String,
    /// What it is subscribed to now; Dante Controller may have changed it.
    pub source: Option<Source>,
    /// Sound has come in within the last tenth of a second. Silence counts, a
    /// flow that stopped does not.
    pub receiving: bool,
    /// The subscription in Dante's words, `None` without one.
    pub subscription: Option<&'static str>,
    pub frames: u64,
    /// Frames of a running flow that were not there when their block was due.
    pub lost: u64,
    /// Of what came, the frames that came too late.
    pub late: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transmitting {
    pub label: String,
    /// The flows that carry it now.
    pub receivers: usize,
}

/// The blocks since the device's last start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Blocks {
    pub run: u64,
    /// Skipped, or done only after they should have been sent: the sound thread
    /// woke or finished too late, or the schedule moved, for a shorter latency
    /// or a clock set anew.
    pub lost: u64,
    /// How often the schedule started again.
    pub restarts: u64,
    /// Blocks that took longer than they last.
    pub overruns: u64,
    pub longest_us: u64,
    /// How far the sound thread was behind at the most, in the last whole
    /// minute, or since the start until there is one. Sound is lost from
    /// [`NetworkTime::send`] on.
    pub behind_us: u64,
    /// The processor panicked and is not called any more; everything after is
    /// silence.
    pub failed: Option<String>,
}

impl Blocks {
    fn of(pump: &PumpView, failed: Option<String>) -> Self {
        Self {
            run: pump.blocks,
            lost: pump.missed + pump.writes_after_send,
            restarts: pump.rebootstraps,
            overruns: pump.overruns,
            longest_us: pump.max_process_us,
            behind_us: (pump.wake_behind_minute_max_us).unwrap_or(pump.wake_behind_max_us),
            failed,
        }
    }
}

/// What a running device tells.
pub(super) struct Live {
    pub(super) clock: Clock,
    pub(super) received: Vec<Received>,
    /// Per live flow, the transmit channels in it, from 1.
    pub(super) flows: Vec<Vec<usize>>,
    pub(super) blocks: Blocks,
}

#[derive(Clone, Default)]
pub(super) struct Received {
    pub(super) source: Option<Source>,
    pub(super) subscription: Option<&'static str>,
    pub(super) frames: u64,
    pub(super) lost: u64,
    pub(super) late: u64,
}

/// The parts of dstack's status line that have no other way out.
#[derive(Deserialize)]
struct Line {
    clock: LineClock,
    #[serde(default)]
    tx: Vec<LineFlow>,
}

#[derive(Deserialize)]
struct LineClock {
    ready: u8,
    source: String,
    holdover: u8,
    re_anchors: u32,
}

#[derive(Deserialize)]
struct LineFlow {
    live: u8,
    #[serde(default)]
    tx_channels: Vec<Option<usize>>,
}

impl Live {
    pub(super) fn read(link: &Link) -> Live {
        let media = link.media();
        let line = serde_json::from_str(&link.status()).unwrap_or_else(|error| {
            tracing::error!(%error, "dstack's status line is not what this version expects");
            Line {
                clock: LineClock {
                    ready: u8::from(media.clock.now_ns().is_some()),
                    source: "unknown".to_string(),
                    holdover: 0,
                    re_anchors: 0,
                },
                tx: Vec::new(),
            }
        });
        let pump = media.engine().unwrap_or_default();
        Live {
            clock: Clock {
                ready: line.clock.ready != 0,
                source: line.clock.source,
                holdover: line.clock.holdover != 0,
                re_anchors: line.clock.re_anchors,
            },
            received: (link.rx_channels().into_iter())
                .zip(media.rx.rings().iter())
                .map(|(channel, ring)| {
                    let counts = ring.counters();
                    Received {
                        source: channel.subscription.map(|asked| Source {
                            channel: asked.tx_channel,
                            device: asked.tx_device,
                        }),
                        subscription: channel.status.map(|status| status.label()),
                        frames: counts.written,
                        lost: counts.holes,
                        late: counts.late,
                    }
                })
                .collect(),
            flows: (line.tx.into_iter())
                .filter(|flow| flow.live != 0)
                .map(|flow| flow.tx_channels.into_iter().flatten().collect())
                .collect(),
            blocks: Blocks::of(
                &pump,
                (media.engine_stats()).and_then(|pump| pump.stream_stats().fault),
            ),
        }
    }

    pub(super) fn receivers(&self, channel: usize) -> usize {
        let carries = |flow: &&Vec<usize>| flow.contains(&(channel + 1));
        self.flows.iter().filter(carries).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_sent_too_late_is_lost_as_one_never_made() {
        let mut pump = PumpView {
            blocks: 1_000,
            missed: 20,
            writes_after_send: 3,
            rebootstraps: 4,
            overruns: 5,
            max_process_us: 600,
            wake_behind_max_us: 7_000,
            ..PumpView::default()
        };
        let mut blocks = Blocks {
            run: 1_000,
            lost: 23,
            restarts: 4,
            overruns: 5,
            longest_us: 600,
            behind_us: 7_000,
            failed: Some("it broke".into()),
        };
        let of = |pump: &PumpView| Blocks::of(pump, Some("it broke".into()));
        assert_eq!(of(&pump), blocks);
        // Once there is a whole minute, only that one counts.
        pump.wake_behind_minute_max_us = Some(800);
        blocks.behind_us = 800;
        assert_eq!(of(&pump), blocks);
    }
}
