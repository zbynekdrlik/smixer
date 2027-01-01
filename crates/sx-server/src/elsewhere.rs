//! What runs on other machines of the rig, for the strips that are silent in
//! the stream while it does ([`StripView::silent_while`]).
//!
//! Each of these machines tells what runs there by the rig's service contract.
//! It is asked again and again, and the engine is told what it says. When it
//! says nothing that can be understood the engine is told nothing: its last word
//! grows old there, and the strip is silent.
//!
//! [`StripView::silent_while`]: sx_proto::StripView::silent_while

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1::{self, SendRequest};
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use sx_proto::Service;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::engine::Engine;

/// Between two questions, and between two tries to connect.
const EVERY: Duration = Duration::from_millis(500);
/// An answer comes within this.
const SILENT: Duration = Duration::from_secs(1);
/// The longest answer, in bytes.
const LONGEST: usize = 262_144;
const PATH: &str = "/api/status";

/// Why it is not known whether something runs.
#[derive(Debug, thiserror::Error)]
enum Fault {
    #[error("the machine is not reached: {0}")]
    Away(std::io::Error),
    #[error("the machine says nothing")]
    Silent,
    #[error("its address is none")]
    NoAddress(#[from] hyper::http::Error),
    #[error("the connection broke off: {0}")]
    Broken(#[from] hyper::Error),
    #[error("the machine answers {0}")]
    Answer(StatusCode),
    #[error("its answer does not come whole: {0}")]
    Torn(Box<dyn std::error::Error + Send + Sync>),
    #[error("its answer is not understood: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the machine does not know it")]
    NotThere,
    #[error("the machine cannot tell: {0:?}")]
    Unclear(String),
}

/// What is read of a machine's status.
#[derive(Deserialize)]
struct Machine {
    services: Vec<Running>,
}

#[derive(Deserialize)]
struct Running {
    id: String,
    /// As systemd has it.
    #[serde(default)]
    active: Option<String>,
}

/// Whether `service` runs by what its machine answered. It does not only when it
/// is certain: what just starts or ends may do already or still what it is there
/// for.
fn runs(answer: &[u8], service: &str) -> Result<bool, Fault> {
    let machine: Machine = serde_json::from_slice(answer)?;
    let mut all = machine.services.into_iter();
    let it = all.find(|it| it.id == service).ok_or(Fault::NotThere)?;
    match it.active.as_deref() {
        Some("inactive" | "failed") => Ok(false),
        Some("active" | "activating" | "deactivating" | "reloading") => Ok(true),
        other => Err(Fault::Unclear(other.unwrap_or_default().to_owned())),
    }
}

/// Asks for ever, for all the strips that the engine has.
pub async fn look(engine: Arc<Engine>) {
    let mut every = interval(EVERY);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut asked = Vec::new();
    // Whoever is not in it any more asks no more.
    let mut asking = JoinSet::new();
    loop {
        every.tick().await;
        // Another engine may have others.
        let there = engine.look(|told| {
            let strips = told.desk.iter().flat_map(|desk| &desk.strips);
            let guarded = strips.filter_map(|it| Some((it.id.clone(), it.silent_while.clone()?)));
            guarded.collect::<Vec<_>>()
        });
        if there != asked {
            asking.abort_all();
            for (strip, service) in &there {
                asking.spawn(follow(Arc::clone(&engine), strip.clone(), service.clone()));
            }
            asked = there;
        }
    }
}

/// Asks for one strip for ever.
async fn follow(engine: Arc<Engine>, strip: String, service: Service) {
    let mut before = None;
    let mut news = |is: Result<bool, String>| {
        let is = Some(is);
        if is != before {
            let Service { at, service, .. } = &service;
            match &is {
                Some(Err(why)) => {
                    tracing::warn!(strip, service, at, why, "nobody knows whether it runs");
                }
                Some(Ok(runs)) => tracing::info!(strip, service, at, runs, "it is known"),
                None => {}
            }
            before = is;
        }
    };
    loop {
        let asked = ask(&service, |runs| {
            engine.tell_service(&strip, runs);
            news(Ok(runs));
        });
        if let Err(fault) = asked.await {
            news(Err(fault.to_string()));
            tokio::time::sleep(EVERY).await;
        }
    }
}

/// Asks on one connection until the machine ends it, which it may after each
/// answer. `tell` gets what it answered.
async fn ask(service: &Service, mut tell: impl FnMut(bool)) -> Result<(), Fault> {
    let stream = timeout(SILENT, TcpStream::connect(&service.at)).await;
    let stream = stream.map_err(|_| Fault::Silent)?.map_err(Fault::Away)?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    let asking = async {
        loop {
            let answer = timeout(SILENT, once(&mut sender, &service.at)).await;
            let answer = answer.map_err(|_| Fault::Silent)??;
            tell(runs(&answer, &service.service)?);
            tokio::time::sleep(EVERY).await;
            if sender.is_closed() {
                return Ok(());
            }
        }
    };
    // It may end in the moment in which the answer is there: what is wrong, if
    // anything is, the question says.
    let carrying = async {
        let _ = connection.await;
        std::future::pending::<Infallible>().await
    };
    tokio::select! {
        asked = asking => asked,
        never = carrying => match never {},
    }
}

/// One question and its whole answer.
async fn once(sender: &mut SendRequest<Empty<Bytes>>, at: &str) -> Result<Bytes, Fault> {
    let question = Request::get(PATH)
        .header(header::HOST, at)
        .body(Empty::new())?;
    sender.ready().await?;
    let answer = sender.send_request(question).await?;
    if answer.status() != StatusCode::OK {
        return Err(Fault::Answer(answer.status()));
    }
    let body = Limited::new(answer.into_body(), LONGEST).collect().await;
    Ok(body.map_err(Fault::Torn)?.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_does_not_run_only_when_that_is_certain() {
        let says = |active: &str| {
            let answer = format!(
                r#"{{"app":"machine","services":[{{"id":"other","active":"inactive"}},
                {{"id":"no-more"}},{{"id":"talk","active":{active},"units":[]}}]}}"#
            );
            runs(answer.as_bytes(), "talk").map_err(|fault| fault.to_string())
        };
        for active in ["active", "activating", "deactivating", "reloading"] {
            assert_eq!(says(&format!("{active:?}")), Ok(true), "{active}");
        }
        for active in ["inactive", "failed"] {
            assert_eq!(says(&format!("{active:?}")), Ok(false), "{active}");
        }
        let unclear = "the machine cannot tell: \"unknown\"".to_owned();
        assert_eq!(says("\"unknown\""), Err(unclear));
        assert_eq!(says("null"), Err("the machine cannot tell: \"\"".into()));
        let not_there = runs(br#"{"services":[]}"#, "talk").unwrap_err();
        assert_eq!(not_there.to_string(), "the machine does not know it");
        assert!(matches!(runs(b"{}", "talk"), Err(Fault::Json(_))));
    }
}
