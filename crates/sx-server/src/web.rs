//! The page over HTTP, its login and its WebSocket.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use astack_rider::Rider;
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::handler::Handler as _;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::ListenerExt as _;
use dstack_endpoint::contract::{self, Info, machine};
use futures_util::{FutureExt, SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::Serialize;
use sx_proto::{Ask, Ended, FromWindow, Missed, PictureHead, ToPage, ToWindow};
use sx_window::{Picture, Reader};
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Interval;
use tower::ServiceExt as _;
use tower_http::compression::CompressionLayer;
use wstack_listen::send::{Beat, Line, newest, within};
use wstack_login::{Door, Login};

use crate::engine::Engine;
use crate::hall::{self, Hall};
use crate::last::{self, Last};
use crate::live::{self, Faders, Service};
use crate::phones::{Heard, Phones};
use crate::pin::{self, WHOSE};
use crate::ride::{self, Would};
use crate::rig::Rig;
use crate::stills::Sends;
use crate::window::{self, Look, Of, View, Windows};
use crate::{Section, Site};

/// The page as Trunk builds it. A build without it serves everything else.
#[derive(RustEmbed)]
#[folder = "../sx-ui/dist"]
#[allow_missing = true]
struct Page;

/// The rig's contract; everything else that is no route of ours is a file.
const RIG: [&str; 5] = [
    "/api/status",
    "/api/config",
    "/api/schema",
    "/api/sources",
    "/api/state",
];

/// How often an open page is told that the server is there.
const THERE: Duration = Duration::from_secs(1);
/// A page that says nothing for so long, not even that it is there, is gone.
const GONE: Duration = Duration::from_secs(10);
/// The longest a message of a page may be: a command is some hundred bytes.
const LONGEST: usize = 16 * 1024;

/// Trunk starts the page by a script in it, and the page sets styles.
const POLICY: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
     style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss:; \
     frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Why the server does not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("port {port}: {source}")]
    Port { port: u16, source: std::io::Error },
    #[error("the logins: {0}")]
    Logins(std::io::Error),
    #[error("the token: {0}")]
    Token(std::io::Error),
}

#[derive(Clone)]
struct Shared {
    engine: Arc<Engine>,
    /// Without them every change is the engine's.
    faders: Option<Faders>,
    windows: Arc<Windows>,
    phones: Arc<Phones>,
    door: Door,
    rig: Router,
}

/// The server, listening.
pub struct Server {
    listener: TcpListener,
    address: SocketAddr,
    router: Router,
    engine: Arc<Engine>,
    /// Where the mix is kept, and what is there.
    keeps: (PathBuf, Option<Last>),
    section: Section,
    fohmixer: Option<Service>,
    hall: Option<(hall::Section, watch::Sender<Hall>, watch::Sender<Would>)>,
}

impl Server {
    /// Takes the ports and reads the logins and the last mix from the folder
    /// `data`.
    ///
    /// # Errors
    ///
    /// Fails when a port is taken and when a file cannot be read.
    pub async fn open(site: Site, data: &Path) -> Result<Self, StartError> {
        let section = site.server;
        let login = pin::make_ready(data).and_then(|()| Login::open(data, None));
        let login = login.map_err(StartError::Logins)?;
        if login.pins().names().map_err(StartError::Logins)?.is_empty() {
            tracing::warn!("there is no PIN: nobody can log in until `smixer-server pin` sets one");
        }
        let mix = site.fohmixer.as_ref().map(live::Section::mix);
        let last = last::read(data);
        let engine = Engine::new(mix.unwrap_or_default(), last.clone());
        // Without a name the rig's map goes by the address.
        let machine = machine::this_machine(section.machine.as_deref()).unwrap_or_else(|error| {
            tracing::warn!(error, "the rig is not told which computer this is");
            None
        });
        let started = SystemTime::now().duration_since(UNIX_EPOCH);
        let info = Info {
            app: "smixer".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            run_id: format!("{:x}", started.unwrap_or_default().as_nanos()),
            machine,
        };
        let token = section.token().map_err(StartError::Token)?;
        let (hall, heard) = watch::channel(Hall::default());
        let (would, does) = watch::channel(Would::default());
        let service = Rig {
            engine: Arc::clone(&engine),
            runtime: tokio::runtime::Handle::current(),
            hall: site.hall.is_some().then_some(heard),
            would: does,
        };
        let hall = site.hall.map(|section| (section, hall, would));
        let door = Door::new(Arc::new(login), "smixer", |_| vec![WHOSE.into()]);
        // First what the page does not show: once the page is there, all is.
        let fohmixer = match site.fohmixer {
            Some(section) => {
                let port = section.port;
                let service = Service::open(section, Arc::clone(&engine)).await;
                Some(service.map_err(|source| StartError::Port { port, source })?)
            }
            None => None,
        };
        let shared = Shared {
            engine: Arc::clone(&engine),
            faders: fohmixer.as_ref().map(Service::faders),
            windows: Arc::new(Windows::new(Arc::clone(&engine))),
            phones: Phones::new(Arc::clone(&engine), section.engine_port),
            door: door.clone(),
            rig: contract::router(info, token, Arc::new(service)),
        };
        let port = section.port;
        let taken = |source| StartError::Port { port, source };
        let listener = TcpListener::bind(("0.0.0.0", port)).await.map_err(taken)?;
        let address = listener.local_addr().map_err(taken)?;
        let router = Router::new()
            .route("/ws", get(socket))
            .route("/ws/window", get(window_socket))
            .route("/ws/listen", get(listen_socket))
            // Packed, as the network card has nothing to spare beside the sound.
            .fallback(other.layer(CompressionLayer::new()))
            .with_state(shared)
            .merge(door.routes())
            .layer(DefaultBodyLimit::max(LONGEST));
        tracing::info!(%address, "listening");
        Ok(Self {
            listener,
            address,
            router,
            engine,
            keeps: (data.to_owned(), last),
            section,
            fohmixer,
            hall,
        })
    }

    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Serves until `end` is done.
    ///
    /// # Errors
    ///
    /// Fails when the network does.
    pub async fn run(self, end: impl Future<Output = ()>) -> std::io::Result<()> {
        let Section {
            engine_port,
            start_engine,
            ..
        } = self.section;
        let (data, last) = self.keeps;
        let keeps = tokio::spawn(last::keep(Arc::clone(&self.engine), data, last));
        let mut hall = JoinSet::new();
        if let Some((section, heard, would)) = self.hall {
            let rider = Rider::new(&section.rider).map_err(std::io::Error::other)?;
            let engine = Arc::clone(&self.engine);
            hall.spawn(ride::along(engine, heard.subscribe(), rider, would));
            let microphones = section.microphones.clone();
            let engine = Arc::clone(&self.engine);
            let played = section.played.clone();
            hall.spawn(hall::tell(engine, heard.subscribe(), microphones, played));
            hall.spawn(hall::listen(section, heard));
        }
        let engine = tokio::spawn(self.engine.keep(engine_port, start_engine));
        // A program that is started here must not hold our connections open.
        let listener = self.listener.tap_io(|stream| {
            if let Err(error) = dstack::winsock::not_inherited(stream) {
                tracing::warn!(%error, "a started program may hold a connection");
            }
        });
        let service = self
            .router
            .into_make_service_with_connect_info::<SocketAddr>();
        let (ending, mut ended) = watch::channel(());
        let ended = async move {
            // It is over also when nobody says so any more.
            let _ = ended.changed().await;
        };
        let mut fohmixer = self.fohmixer.map(|it| tokio::spawn(it.run(ended)));
        let served = tokio::select! {
            served = async { axum::serve(listener, service).await } => served,
            failed = until_it_fails(fohmixer.as_mut()) => failed,
            () = end => Ok(()),
        };
        drop(ending);
        if let Some(fohmixer) = fohmixer.filter(|it| !it.is_finished()) {
            // It says goodbye, which takes a moment at most.
            let _ = fohmixer.await;
        }
        keeps.abort();
        engine.abort();
        served
    }
}

/// Waits for the end of what stands in for Live; for ever when there is none.
async fn until_it_fails(it: Option<&mut JoinHandle<std::io::Result<()>>>) -> std::io::Result<()> {
    match it {
        Some(it) => it.await?,
        None => std::future::pending().await,
    }
}

impl Shared {
    /// Why whoever sent `headers` gets no WebSocket.
    fn refuses(&self, headers: &HeaderMap) -> Option<Response> {
        let refused = self.door.who(headers).err()?;
        Some(refused.into_response())
    }
}

async fn socket(
    State(shared): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Some(refused) = shared.refuses(&headers) {
        return refused;
    }
    upgrade
        .max_message_size(LONGEST)
        .on_upgrade(move |socket| talk(socket, shared, headers, format!("page {}", from.ip())))
}

async fn window_socket(
    State(shared): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Some(refused) = shared.refuses(&headers) {
        return refused;
    }
    let who = format!("page {}", from.ip());
    upgrade
        .max_message_size(LONGEST)
        .on_upgrade(move |socket| show_window(socket, shared, headers, who))
}

async fn listen_socket(
    State(shared): State<Shared>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Some(refused) = shared.refuses(&headers) {
        return refused;
    }
    upgrade
        .max_message_size(LONGEST)
        .on_upgrade(move |mut socket| async move {
            // It ends with the page, which is no fault.
            let _ = tokio::select! {
                ended = let_hear(&mut socket, &shared) => ended,
                () = shared.door.over(&headers, WHOSE) => Ok(()),
            };
        })
}

/// Sends a page the headphones until it goes: every packet, unless the page is
/// behind, and why there is none.
async fn let_hear(socket: &mut WebSocket, shared: &Shared) -> Result<(), axum::Error> {
    let mut heard = shared.phones.listen().map_err(axum::Error::new)?;
    let mut line = Line::new();
    loop {
        let message = tokio::select! {
            heard = newest(&mut heard) => match heard {
                Ok(Heard::Packet(packet)) => {
                    line.silent(None);
                    if !line.takes() {
                        continue;
                    }
                    Message::Binary(packet)
                }
                Ok(Heard::Nothing(why)) => {
                    let why = json(&why);
                    line.silent(Some(why.clone()));
                    Message::Text(why.into())
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return Ok(()),
            },
            beat = line.beat() => match beat {
                Beat::Ping(number) => Message::Ping(number.into()),
                Beat::Say(why) => Message::Text(why.into()),
                Beat::Gone => return Ok(()),
            },
            said = socket.recv() => {
                match said.transpose()? {
                    Some(Message::Pong(number)) => line.pong(&number),
                    Some(Message::Close(_)) | None => return Ok(()),
                    Some(_) => line.heard(),
                }
                continue;
            }
        };
        if !within(socket.send(message)).await {
            return Ok(());
        }
    }
}

/// Whether the page at the other end is still there. A tablet that falls asleep
/// or loses its network says nothing of it, and neither does TCP for a long
/// time.
struct Pulse {
    beat: Interval,
    heard: Instant,
}

impl Pulse {
    fn new() -> Self {
        Self {
            beat: tokio::time::interval(THERE),
            heard: Instant::now(),
        }
    }

    /// Something came from it, or it took something.
    fn heard(&mut self) {
        self.heard = Instant::now();
    }

    /// Waits for the time to ask again. False: it does not answer any more.
    async fn beat(&mut self) -> bool {
        self.beat.tick().await;
        self.heard.elapsed() < GONE
    }
}

/// Sends, unless the page takes nothing any more.
async fn send(socket: &mut WebSocket, message: Message) -> Result<(), axum::Error> {
    let sent = tokio::time::timeout(GONE, socket.send(message)).await;
    sent.map_err(axum::Error::new)?
}

/// Shows a plug-in's window to a page and has it worked from there, as long as
/// the login in `headers` lasts.
async fn show_window(mut socket: WebSocket, shared: Shared, headers: HeaderMap, who: String) {
    // It says at once which one.
    let first = tokio::time::timeout(THERE * 5, socket.recv()).await;
    let Ok(Some(Ok(Message::Text(first)))) = first else {
        return;
    };
    let Ok(ToWindow::Show {
        insert,
        plugin,
        small,
    }) = serde_json::from_str(&first)
    else {
        tracing::warn!(who, "a page does not say which window it wants");
        return;
    };
    let of = Of { insert, plugin };
    if small {
        let ended = tokio::select! {
            ended = show_small(&mut socket, &shared, &who, &of) => ended,
            () = shared.door.over(&headers, WHOSE) => Ok(Some(Ended::LoggedOut)),
        };
        if let Ok(Some(why)) = ended {
            end(socket, why).await;
        }
        return;
    }
    let view = match open_window(&mut socket, &shared, &who, &of).await {
        Ok(view) => view,
        Err(why) => {
            end(socket, why).await;
            return;
        }
    };
    tracing::info!(who, ?of, "a plug-in's window is shown");
    let ended = tokio::select! {
        ended = work_window(&mut socket, &shared, &who, &of, &view) => ended,
        () = shared.door.over(&headers, WHOSE) => Ok(Some(Ended::LoggedOut)),
    };
    match ended {
        Ok(Some(why)) => {
            let why = view.why(why);
            tracing::info!(who, ?of, ?why, "a plug-in's window is not shown any more");
            // Before it is closed, which may take a while. The page may be gone.
            end(socket, why).await;
        }
        Ok(None) => tracing::info!(who, ?of, "a plug-in's window is left"),
        Err(error) => tracing::info!(who, ?of, %error, "a plug-in's window is left"),
    }
    // As they leave it. The page may not have been sent the last one.
    if let Look::Now(picture) = &*view.look().borrow() {
        shared.windows.keep(&of, &view, picture);
    }
    shared.windows.leave(&who, view).await;
}

/// Has the page read why there is nothing more to see, and lets it go. A
/// connection that is dropped with something of the page still unread breaks off,
/// and on Windows what was said last is lost with it.
async fn end(mut socket: WebSocket, why: Ended) {
    let last = [text(&FromWindow::Ended { why }), Message::Close(None)];
    for message in last {
        if send(&mut socket, message).await.is_err() {
            return;
        }
    }
    let goes = async { while let Some(Ok(_)) = socket.recv().await {} };
    // It may have gone without a word.
    let _ = tokio::time::timeout(THERE, goes).await;
}

/// Opens it, however long that takes: the page hears meanwhile that somebody is
/// there.
async fn open_window(
    socket: &mut WebSocket,
    shared: &Shared,
    who: &str,
    of: &Of,
) -> Result<View, Ended> {
    // To its end, also when the page is gone: else nobody would close it.
    let mut opening = std::pin::pin!(shared.windows.show(who, of, false));
    let mut there = tokio::time::interval(THERE);
    loop {
        tokio::select! {
            opened = &mut opening => return opened,
            _ = there.tick() => {
                let _ = send(socket, text(&FromWindow::There)).await;
            }
        }
    }
}

fn text(message: &impl Serialize) -> Message {
    Message::Text(json(message).into())
}

fn json(message: &impl Serialize) -> String {
    // Simple kinds, which can always be written.
    serde_json::to_string(message).unwrap_or_default()
}

/// A browser answers it by itself.
fn ping() -> Message {
    Message::Ping(Bytes::new())
}

/// Sends the small picture of a window, and the next one when it is out of date,
/// until the page goes, which is nothing, or there is none, which is why.
async fn show_small(
    socket: &mut WebSocket,
    shared: &Shared,
    who: &str,
    of: &Of,
) -> Result<Option<Ended>, axum::Error> {
    let mut changes = shared.windows.changes();
    let mut sends = Sends::default();
    let mut pulse = Pulse::new();
    // As long as this is here, somebody wants a picture.
    let asked = Arc::new(());
    let mut taking: Option<JoinHandle<Result<(), Ended>>> = None;
    // Once a second is enough to ask whether it can be taken now.
    let mut may_ask = true;
    loop {
        match shared.windows.small(of) {
            Some(Some(picture)) => {
                if let Some(number) = sends.next(&picture) {
                    send(socket, Message::Binary(bytes(&picture, number))).await?;
                }
            }
            // Apart from this page: a window that was opened is closed again also
            // when the page is gone.
            Some(None) if taking.is_none() && may_ask => {
                may_ask = false;
                let windows = Arc::clone(&shared.windows);
                let (who, of) = (who.to_owned(), of.clone());
                let asked = Arc::downgrade(&asked);
                taking = Some(tokio::spawn(
                    async move { windows.take(&who, &of, asked).await },
                ));
            }
            Some(None) | None => {}
        }
        let taken = async {
            match &mut taking {
                Some(taking) => taking.await,
                None => std::future::pending().await,
            }
        };
        let said = tokio::select! {
            taken = taken => {
                taking = None;
                match taken {
                    Ok(Ok(())) => continue,
                    Ok(Err(why)) => return Ok(Some(why)),
                    Err(error) => {
                        tracing::error!(%error, "the taking of a small picture broke off");
                        return Ok(Some(Ended::NotOpened));
                    }
                }
            }
            () = changes.next() => continue,
            said = socket.recv() => said,
            there = pulse.beat() => {
                if !there {
                    return Ok(None);
                }
                may_ask = true;
                send(socket, ping()).await?;
                send(socket, text(&FromWindow::There)).await?;
                continue;
            }
        };
        pulse.heard();
        match said.transpose()? {
            Some(Message::Text(said)) => {
                if let Ok(ToWindow::Seen { picture }) = serde_json::from_str(&said) {
                    sends.seen(picture);
                }
            }
            Some(Message::Close(_)) | None => return Ok(None),
            Some(_) => {}
        }
    }
}

/// Sends the pictures and does what comes back, until the page goes, which is
/// nothing, or the pictures end, which is why.
async fn work_window(
    socket: &mut WebSocket,
    shared: &Shared,
    who: &str,
    of: &Of,
    view: &View,
) -> Result<Option<Ended>, axum::Error> {
    let mut look = view.look();
    let mut reader = Reader::default();
    let mut pulse = Pulse::new();
    // Whether a press was dropped that had to wait: what is there already was
    // done meanwhile, and comes too late as well.
    let mut is_late = false;
    loop {
        // Apart from the sending: the lock is the pictures' too.
        let now = look.borrow_and_update().clone();
        match now {
            Look::Now(picture) if reader.takes(picture.number) => {
                reader.sent(picture.number);
                shared.windows.keep(of, view, &picture);
                send(socket, Message::Binary(bytes(&picture, picture.number))).await?;
            }
            Look::Ended(why) => return Ok(Some(why)),
            Look::Now(_) | Look::Coming => {}
        }
        let there = match is_late {
            true => socket.recv().now_or_never(),
            false => None,
        };
        is_late = there.is_some();
        let said = match there {
            Some(said) => said,
            None => tokio::select! {
                changed = look.changed() => {
                    if changed.is_err() {
                        return Ok(Some(Ended::Gone));
                    }
                    continue;
                }
                said = socket.recv() => said,
                there = pulse.beat() => {
                    if !there {
                        return Ok(None);
                    }
                    // The one for the browser, the other for the page.
                    send(socket, ping()).await?;
                    send(socket, text(&FromWindow::There)).await?;
                    continue;
                }
            },
        };
        pulse.heard();
        let said = match said.transpose()? {
            Some(Message::Text(said)) => said,
            Some(Message::Close(_)) | None => return Ok(None),
            Some(_) => continue,
        };
        let Ok(said) = serde_json::from_str::<ToWindow>(&said) else {
            tracing::warn!("a page asks a window what is not known");
            return Ok(None);
        };
        if let ToWindow::Seen { picture } = said {
            reader.seen(picture);
        }
        let Some(input) = window::input(&said).filter(|_| !is_late) else {
            continue;
        };
        match shared.windows.act(who, view, &input).await {
            Ok(None) => {}
            Ok(Some(why)) => {
                is_late = why == Missed::NotNow;
                send(socket, text(&FromWindow::Missed { why })).await?;
            }
            Err(why) => return Ok(Some(why)),
        }
    }
}

/// A picture as it goes to the page, where it has this `number`.
fn bytes(picture: &Picture, number: u64) -> Bytes {
    let head = PictureHead {
        number,
        width: picture.width,
        height: picture.height,
        left: picture.corner.x,
        top: picture.corner.y,
    };
    [&head.bytes()[..], &picture.jpeg].concat().into()
}

/// Hands on what the engine says and what the page asks, as long as the login
/// in `headers` lasts.
async fn talk(socket: WebSocket, shared: Shared, headers: HeaderMap, who: String) {
    tracing::info!(who, "a page is there");
    let engine = &shared.engine;
    let (mut to_page, mut from_page) = socket.split();
    let (answers, mut answered) = mpsc::unbounded_channel::<Utf8Bytes>();
    // Apart from what is told: a page may be slow to take it.
    let logged_in = async {
        shared.door.over(&headers, WHOSE).await;
        Ok(())
    };
    let mut there = tokio::time::interval(THERE);
    let tell = async {
        loop {
            let (now, mut news) = engine.listen();
            for news in now {
                to_page.send(Message::Text(news.text)).await?;
            }
            loop {
                let text = tokio::select! {
                    // An answer comes after the state that it is about.
                    biased;
                    news = news.recv() => match news {
                        Ok(news) => news.text,
                        // It was too slow: everything as it is now.
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return Ok(()),
                    },
                    Some(answer) = answered.recv() => answer,
                    _ = there.tick() => {
                        to_page.send(ping()).await?;
                        let Some(server) = engine.server_now() else {
                            continue;
                        };
                        server
                    }
                };
                to_page.send(Message::Text(text)).await?;
            }
        }
    };
    let take = async {
        // It answers every ping, so nothing for so long is its end.
        while let Ok(Some(message)) = tokio::time::timeout(GONE, from_page.next()).await {
            let Message::Text(text) = message? else {
                continue;
            };
            let ask: Ask = match serde_json::from_str(&text) {
                Ok(ask) => ask,
                Err(error) => {
                    tracing::warn!(who, %error, "a page asks what is not known");
                    break;
                }
            };
            // In the order in which they came; the answers when they are there.
            let begun = match &shared.faders {
                Some(faders) => faders.begin(&who, ask.command).await,
                None => engine.begin(&who, ask.command).await,
            };
            let answers = answers.clone();
            tokio::spawn(async move {
                let result = match begun {
                    Ok(pending) => pending.wait().await,
                    Err(why) => Err(why),
                };
                let done = ToPage::Done {
                    id: ask.id,
                    error: result.err(),
                };
                if let Ok(done) = serde_json::to_string(&done) {
                    // The page may be gone.
                    let _ = answers.send(done.into());
                }
            });
        }
        Ok::<(), axum::Error>(())
    };
    let ended: Result<(), axum::Error> = tokio::select! {
        ended = tell => ended,
        ended = take => ended,
        ended = logged_in => ended,
    };
    match ended {
        Ok(()) => tracing::info!(who, "a page is gone"),
        Err(error) => tracing::info!(who, %error, "a page is gone"),
    }
}

/// The rig's routes, and the files of the page.
async fn other(State(shared): State<Shared>, request: Request) -> Response {
    let path = request.uri().path();
    if RIG.contains(&path) {
        // The rig's map is no browser. A page of another site is one, and with
        // a name that points to this computer the browser takes it for ours.
        if !request.method().is_safe() && request.headers().contains_key(header::ORIGIN) {
            return StatusCode::FORBIDDEN.into_response();
        }
        return match shared.rig.oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
    }
    let path = path.trim_start_matches('/');
    file(if path.is_empty() { "index.html" } else { path })
}

/// How long a browser may keep a file: Trunk names the program and its style by
/// what is in them. The others are asked for each time, or a new page would run
/// with an old part of itself.
fn keep(path: &str) -> &'static str {
    let name = path.rsplit_once('.').map_or(path, |(name, _)| name);
    let name = name.strip_suffix("_bg").unwrap_or(name);
    let is_named_by_content = name.rsplit_once('-').is_some_and(|(_, hash)| {
        hash.len() >= 12 && hash.bytes().all(|digit| digit.is_ascii_hexdigit())
    });
    if is_named_by_content {
        "public, max-age=86400"
    } else {
        "no-cache"
    }
}

fn file(path: &str) -> Response {
    let Some(file) = Page::get(path) else {
        let why = if path == "index.html" {
            "this server was built without its page"
        } else {
            "there is no such file"
        };
        return (StatusCode::NOT_FOUND, why).into_response();
    };
    let kind = mime_guess::from_path(path).first_or_octet_stream();
    let mut response = file.data.into_owned().into_response();
    let headers = response.headers_mut();
    if let Ok(kind) = HeaderValue::from_str(kind.as_ref()) {
        headers.insert(header::CONTENT_TYPE, kind);
    }
    for (name, value) in [
        (header::CACHE_CONTROL, keep(path)),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_goes_with_what_is_known_of_it() {
        let picture = Picture {
            number: 7,
            width: 640,
            height: 480,
            corner: sx_window::Spot { x: 3, y: 4 },
            jpeg: b"jpeg".to_vec(),
            took: Duration::ZERO,
        };
        let sent = bytes(&picture, 7);
        let (head, jpeg) = PictureHead::read(&sent).unwrap();
        assert_eq!((head.number, head.width, head.height), (7, 640, 480));
        assert_eq!((head.left, head.top, jpeg), (3, 4, &b"jpeg"[..]));
    }

    #[tokio::test]
    async fn a_page_is_gone_when_it_says_nothing_and_there_when_it_does() {
        let mut pulse = Pulse {
            beat: tokio::time::interval(Duration::from_millis(1)),
            ..Pulse::new()
        };
        assert!(pulse.beat().await);
        pulse.heard -= GONE;
        assert!(!pulse.beat().await);
        pulse.heard();
        assert!(pulse.beat().await);
    }

    #[test]
    fn a_new_version_of_the_page_is_seen_at_once() {
        for asked_for_each_time in [
            "index.html",
            "site.webmanifest",
            "snippets/wstack-listen-0123456789abcdef/player.js",
            "snippets/wstack-listen-0123456789abcdef/limiter.js",
            "some-thing.js",
        ] {
            assert_eq!(keep(asked_for_each_time), "no-cache");
        }
        for kept in [
            "sx-ui-0123456789abcdef.js",
            // Trunk leaves out zeros in front.
            "sx-ui-780ee30855fdb42_bg.wasm",
        ] {
            assert_ne!(keep(kept), "no-cache", "{kept}");
        }
    }
}
