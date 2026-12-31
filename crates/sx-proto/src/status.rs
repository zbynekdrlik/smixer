//! How the engine and everything around it is, once a second and whenever
//! something changes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::desk::{InsertId, PluginId, SourceId};
use crate::state::Learned;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    #[default]
    Ok,
    /// Heard as it should be, but someone should look.
    Warn,
    /// The stream is not as it should be.
    Bad,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// Whether it is switched on ([`crate::Command::Power`]).
    pub power: bool,
    pub health: Health,
    /// What is wrong, in words, the worst first.
    pub problems: Vec<String>,
    /// Seconds since the program started.
    pub uptime_s: u64,
    /// Nothing while it is switched off.
    pub dante: Option<DanteStatus>,
    pub chains: Vec<ChainStatus>,
    /// Frames that never came to the mixer.
    pub lost_frames: u64,
    /// How often the media time went back.
    pub restarts: u64,
    /// Blocks an insert returned broken and that were silenced.
    pub broken: u64,
    /// What every source of every strip waits before the strip's fader, in
    /// milliseconds. Less than nothing: its way there needs that much more time
    /// than there is, and it is heard late.
    pub waits_ms: Vec<Vec<f64>>,
    /// Which sources of every strip came in the last minute with more than fits:
    /// their highest places were cut off before they were here.
    pub cut: Vec<Vec<bool>>,
    /// What the sound of every strip waits behind its fader, in milliseconds.
    pub held_ms: Vec<f64>,
    /// The strips that are silent in the stream whatever their mute says
    /// ([`StripView::silent_while`](crate::StripView::silent_while)), by their
    /// ids, and why.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub silenced: BTreeMap<String, Silenced>,
    /// Nothing from an engine that cannot save a tuning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tuning: Option<TuningStatus>,
    /// The plug-ins that learn ([`crate::Command::Learn`]), and what came of it
    /// last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lessons: Vec<LessonStatus>,
    /// The two sources that are compared, or were last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lag: Option<Box<LagStatus>>,
}

/// Why a strip is silent in the stream whatever its mute says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Silenced {
    /// What it is silent for runs.
    Runs,
    /// Nobody knows whether that runs.
    Unknown,
}

/// How much later one source hears what another one does
/// ([`crate::Command::FindLag`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LagStatus {
    pub of: SourceId,
    pub after: SourceId,
    /// So long both were listened to; an answer needs 17 seconds in which both
    /// hear the same.
    pub seconds: u32,
    /// So many milliseconds `of` hears it later; less than nothing: earlier.
    /// Nothing until it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later_ms: Option<f64>,
    /// So many of the last five pieces that told anything agree on it; none when
    /// it was found before and does not hold any more.
    #[serde(default)]
    pub agree: u32,
    /// Nobody listens any more.
    #[serde(default)]
    pub is_over: bool,
}

/// How it goes with a plug-in that learns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LessonStatus {
    pub plugin: PluginId,
    pub state: LessonState,
    /// How loud the sound was meanwhile, in LUFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
    /// Why it did not learn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What it has set anew, as far as it tells.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<Change>,
}

/// The [`LessonStatus::problem`] of a plug-in that waited for its sound too long.
pub const NO_SOUND: &str = "no sound came that it could learn from";

/// A setting of a plug-in before it learned and after, in its own words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub title: String,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LessonState {
    /// The second one is loaded.
    Loads,
    /// For its sound, and until that is on its point.
    Waits,
    Learns,
    Learned,
    Failed,
}

/// The saved [`crate::Tuning`] and the one of now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TuningStatus {
    /// When it was saved, in seconds since 1970; nothing: never.
    pub saved_at: Option<u64>,
    /// The one of now is another one.
    pub differs: bool,
    /// The saved one is heard.
    pub is_saved: bool,
    /// It was asked for, and its plug-ins are loaded.
    pub is_coming: bool,
    /// The saved one is what plug-ins learned beside the one of now.
    pub is_learned: bool,
    /// So many times it has taken the place of the one of now since the engine
    /// began. What was changed before that cannot be taken back.
    pub used: u64,
}

/// The channels of [`DanteStatus::send`] with the stream, left and right.
pub const STREAM_OUTPUTS: [usize; 2] = [0, 1];
/// Those the operator's headphones hang on, left and right.
pub const LISTEN_OUTPUTS: [usize; 2] = [2, 3];

/// The Dante device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DanteStatus {
    pub name: String,
    pub state: DeviceState,
    /// How often it was started.
    pub starts: u64,
    /// Why it does not run, or ended last.
    pub error: Option<String>,
    /// Whether it has other control ports than its own, which another program
    /// has.
    pub other_ports: bool,
    /// Whether the network's clock is there.
    pub clock: bool,
    pub receive: Vec<Receiving>,
    pub send: Vec<Sending>,
    /// Blocks that were not ready when they should have been sent.
    pub lost_blocks: u64,
    /// Blocks that took longer than they last, and the longest one.
    pub overruns: u64,
    pub longest_us: u64,
    /// How far the sound thread was behind at the most lately, and from where on
    /// sound is lost by it; 0 when that is not known.
    pub behind_us: u64,
    pub in_hand_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceState {
    /// The network or its address is not there yet.
    #[default]
    Waiting,
    Running,
    /// The start failed and is tried again.
    Retrying,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Receiving {
    pub label: String,
    /// `channel@device`.
    pub source: Option<String>,
    /// Whether sound comes in; silence counts as sound.
    pub receiving: bool,
    pub lost: u64,
    pub late: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sending {
    pub label: String,
    /// How many receivers take it.
    pub receivers: usize,
}

/// A chain of plug-ins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChainStatus {
    pub insert: InsertId,
    pub state: ChainState,
    /// What it delays, in milliseconds.
    #[serde(default)]
    pub latency_ms: f64,
    /// What went wrong last.
    #[serde(default)]
    pub problem: Option<String>,
    /// How often its process was started again.
    #[serde(default)]
    pub restarts: u64,
    /// Blocks it was late for; the sound without it was heard then.
    #[serde(default)]
    pub missed: u64,
    /// Blocks in which the sound without it was heard although it is wanted, for
    /// whatever reason: late, broken down, or not started again yet.
    #[serde(default)]
    pub dry: u64,
    /// The one of its plug-ins whose window is open on the computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowView>,
    /// Its plug-ins in their order; nothing before they have started, and from
    /// an engine that cannot have them learn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginStatus>,
}

/// What is known of a plug-in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginStatus {
    /// It has a switch with which it learns.
    pub can_learn: bool,
    /// Whether it ever learned, as far as its settings tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_learned: Option<bool>,
    /// When it did so here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub learned: Option<Learned>,
}

/// The window of a plug-in on the mixing computer, for the server, which shows
/// it in the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowView {
    /// Which plug-in of the chain.
    pub plugin: usize,
    /// Windows' number for it, and for the process it belongs to.
    pub handle: u64,
    pub process: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChainState {
    /// Its sound is heard.
    Running,
    /// Taken out by hand.
    Off,
    /// Its process starts; the sound goes past it.
    Starting,
    /// It cannot be started; the sound goes past it.
    Failed,
}
