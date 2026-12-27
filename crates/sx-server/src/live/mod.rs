//! smixer in the place of Ableton Live, for fohmixer.
//!
//! fohmixer moves the faders of the stream from its own page. Its hub on the
//! mixing computer talks to a control script in Live. This answers the hub as
//! that script does, with the engine behind it, so that nobody who works with
//! fohmixer notices the change: a set with a track for every fader ([`set`]),
//! what it says at a moment ([`moment`]), the commands ([`commands`]), the
//! connection ([`talk`]), and the loudness ([`loudness`]). As long as Live mixes
//! too, both have the same faders ([`follow`]), and while Live is the one the
//! stream comes from, a page of smixer moves those of Live.
//!
//! It is there only while the mixer plays. A hub that comes earlier is turned
//! away, as it is while Live does not run, and tries again.

mod build;
mod commands;
mod follow;
mod loudness;
mod moment;
mod set;
mod site;
mod talk;
#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::serve::ListenerExt as _;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::engine::{Engine, Pending};
use crate::lock;
use moment::{Moment, Written};
use set::Set;
pub use site::{Section, SiteError};

/// The longest message, 16 MiB as in Live's control script: a hub asks for
/// hundreds of things at once.
const LONGEST: usize = 16_777_216;
/// How long the connections have to end.
const LAST_WORDS: Duration = Duration::from_millis(300);

/// Everything the connections share.
struct Live {
    engine: Arc<Engine>,
    section: Section,
    /// The set, and the desk of the engine it was made for.
    set: Mutex<Option<(sx_proto::Desk, Arc<Set>)>>,
    written: Mutex<Written>,
    follows: follow::Follows,
    /// Says when it ends, to every connection.
    end: watch::Sender<()>,
}

impl Live {
    /// The set and what it says now; nothing while the mixer does not play.
    fn now(&self) -> Option<(Arc<Set>, Moment)> {
        let (desk, moment) = Moment::of(self.engine.told())?;
        let mut set = lock(&self.set);
        let made = match set.take().filter(|(of, _)| *of == desk) {
            Some((_, made)) => made,
            None => {
                let made = Set::new(&desk, &self.section);
                for track in &made.missing {
                    tracing::error!(track, "the engine has no such strip or submaster");
                }
                Arc::new(made)
            }
        };
        *set = Some((desk, Arc::clone(&made)));
        Some((made, moment))
    }

    /// The same, and nothing either while the engine hangs.
    fn now_for_sure(&self) -> Option<(Arc<Set>, Moment)> {
        self.now().filter(|(_, moment)| !moment.hangs())
    }

    /// Whether a hub is connected. A hub that talks to Live is not.
    fn is_asked(&self) -> bool {
        self.end.receiver_count() > 0
    }
}

/// The faders for the page: Live's, as long as those are the ones that count.
#[derive(Clone)]
pub(crate) struct Faders(Arc<Live>);

impl Faders {
    /// Hands a change that a page asks for to whom it concerns, in the order in
    /// which they come.
    pub async fn begin(&self, by: &str, command: sx_proto::Command) -> Result<Pending, String> {
        let live = &self.0;
        // The engine goes with Live then, as with whatever is done there.
        if !live.is_asked()
            && let Some(given) = live
                .follows
                .give(by, &command, *live.engine.mixes().borrow())
        {
            return Ok(given);
        }
        live.engine.begin(by, command).await
    }
}

/// The place where fohmixer's hub finds the mixer.
pub(crate) struct Service {
    listener: TcpListener,
    live: Arc<Live>,
}

impl Service {
    /// Takes the port, on the computer itself only: whoever connects moves
    /// the faders without a word who it is.
    pub async fn open(section: Section, engine: Arc<Engine>) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, section.port)).await?;
        tracing::info!(port = section.port, "listening for fohmixer");
        let live = Live {
            follows: follow::Follows::of(&section),
            engine,
            section,
            set: Mutex::default(),
            written: Mutex::default(),
            end: watch::Sender::new(()),
        };
        Ok(Self {
            listener,
            live: Arc::new(live),
        })
    }

    /// The faders as a page moves them.
    pub fn faders(&self) -> Faders {
        Faders(Arc::clone(&self.live))
    }

    /// Serves until `end` is done.
    pub async fn run(self, end: impl Future<Output = ()>) -> std::io::Result<()> {
        let live = self.live;
        let router = Router::new().fallback(greet).with_state(Arc::clone(&live));
        let listener = self.listener.tap_io(|stream| {
            let ready = stream.set_nodelay(true);
            if let Err(error) = ready.and(dstack::winsock::not_inherited(stream)) {
                tracing::warn!(%error, "a connection is not as it should be");
            }
        });
        let served = tokio::select! {
            served = async { axum::serve(listener, router).await } => served,
            failed = loudness::send(&live, live.section.loudness) => failed,
            () = follow::follow(&live) => Ok(()),
            () = end => Ok(()),
        };
        live.end.send_replace(());
        // Those that take longer are cut off.
        let _ = tokio::time::timeout(LAST_WORDS, live.end.closed()).await;
        served
    }
}

/// A browser says which page it is, and every page of the world could connect
/// from a browser on this computer. fohmixer's hub is no browser.
async fn greet(
    State(live): State<Arc<Live>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if headers.contains_key(header::ORIGIN) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some((set, _)) = live.now() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "the mixer does not play").into_response();
    };
    let end = live.end.subscribe();
    live.follows.hub_comes();
    upgrade
        .max_message_size(LONGEST)
        .on_upgrade(async move |socket| talk::talk(socket, &live, &set, end).await)
}
