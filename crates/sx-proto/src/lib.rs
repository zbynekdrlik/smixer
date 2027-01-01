//! What smixer's programs and its page say to each other.
//!
//! The engine owns everything: the [`Desk`] (what the site file makes of it),
//! the [`State`] (what the operator set), the [`Values`] and the [`Status`].
//! It sends each of them whole, whenever it changes, and takes [`Command`]s.
//! The server hands them on to the page as they are, so there is one set of
//! types from the sound to the screen.
//!
//! Between programs the messages travel as length-prefixed JSON. New fields
//! are added with a default: a reader leaves out what it does not know, so
//! programs one version apart understand each other.

mod command;
mod desk;
mod device;
mod message;
mod page;
mod state;
mod status;
mod tuning;
mod unheard;
mod values;
mod window;

pub use astack_dynamics::{CompressorSettings, GateSettings};
pub use astack_eq::settings::{BandSettings, EqualiserSettings, Shape};
pub use command::{Command, FINDS_LAG};
pub use desk::{
    Desk, Fader, InsertId, InsertView, Place, PluginId, Service, SourceId, SourceView, StripView,
    SubmasterView,
};
pub use device::DeviceSettings;
pub use message::{
    FromEngine, KNOWS_ALONE, KNOWS_AT_ONCE, KNOWS_LEAD, KNOWS_SERVICE, PROTO, ToEngine,
};
pub use page::{
    Ask, EngineView, HEARD_S, HISTORY_S, HallKind, HallView, Heard, History, PIN_DIGITS,
    ServerView, ToPage,
};
pub use state::{
    ALONE_DB, AUTO_DB, DeviceSet, FADER_MAX_DB, FADER_MIN_DB, LATE_MS, LEAD_DB, Learned, Listen,
    POINT_LUFS, SPILL_LU, SourceState, State, StripState, SubmasterState, TRIM_DB,
};
pub use status::{
    ChainState, ChainStatus, Change, DanteStatus, DeviceState, Health, LISTEN_OUTPUTS, LagStatus,
    LessonState, LessonStatus, NO_SOUND, PluginStatus, Receiving, STREAM_OUTPUTS, Sending,
    Silenced, Status, TuningStatus, WindowView,
};
pub use tuning::Tuning;
pub use unheard::Unheard;
pub use values::{
    BAND_1_KHZ, BANDS_AN_OCTAVE, InsertValues, Loud, SILENCE_DB, SoundValues, SpectrumValues,
    StreamValues, StripValues, Values, level,
};
pub use window::{Ended, FromWindow, Missed, PictureHead, ToWindow, WindowKey};
