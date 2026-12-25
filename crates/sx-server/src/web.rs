//! The page over HTTP, its login and its WebSocket.

use std::net::SocketAddr;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::ListenerExt as _;
use axum::{Json, Router};
use dstack_endpoint::contract::{self, Info, machine};
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use sx_proto::{Ask, Ended, FromWindow, PictureHead, ToPage, ToWindow};
use sx_window::{Picture, Reader};
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Interval;
use tower::ServiceExt as _;

use crate::engine::Engine;
use crate::live::Service;
use crate::login::{Login, Refusal};
use crate::phones::{Heard, Phones};
use crate::rig::Rig;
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

const COOKIE: &str = "smixer";
/// How often an open page is told that the server is there, and its login is
/// looked at.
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
    windows: Arc<Windows>,
    phones: Arc<Phones>,
    login: Arc<Login>,
    rig: Router,
}

/// The server, listening.
pub struct Server {
    listener: TcpListener,
    address: SocketAddr,
    router: Router,
    engine: Arc<Engine>,
    section: Section,
    fohmixer: Option<Service>,
}

impl Server {
    /// Takes the ports and reads the logins from the folder `data`.
    ///
    /// # Errors
    ///
    /// Fails when a port is taken and when a file cannot be read.
    pub async fn open(site: Site, data: &Path) -> Result<Self, StartError> {
        let section = site.server;
        let login = Arc::new(Login::open(data).map_err(StartError::Logins)?);
        if !login.has_pin() {
            tracing::warn!("there is no PIN: nobody can log in until `smixer-server pin` sets one");
        }
        let engine = Engine::new();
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
        let service = Rig {
            engine: Arc::clone(&engine),
            runtime: tokio::runtime::Handle::current(),
        };
        let shared = Shared {
            engine: Arc::clone(&engine),
            windows: Arc::new(Windows::new(Arc::clone(&engine))),
            phones: Phones::new(Arc::clone(&engine), section.engine_port),
            login,
            rig: contract::router(info, token, Arc::new(service)),
        };
        let port = section.port;
        let taken = |source| StartError::Port { port, source };
        // First what the page does not show: once the page is there, all is.
        let fohmixer = match site.fohmixer {
            Some(section) => {
                let port = section.port;
                let service = Service::open(section, Arc::clone(&engine)).await;
                Some(service.map_err(|source| StartError::Port { port, source })?)
            }
            None => None,
        };
        let listener = TcpListener::bind(("0.0.0.0", port)).await.map_err(taken)?;
        let address = listener.local_addr().map_err(taken)?;
        let router = Router::new()
            .route("/ws", get(socket))
            .route("/ws/window", get(window_socket))
            .route("/ws/listen", get(listen_socket))
            .route("/api/login", post(enter))
            .route("/api/logout", post(leave))
            .route("/api/session", get(session))
            .fallback(other)
            .layer(DefaultBodyLimit::max(LONGEST))
            .with_state(shared);
        tracing::info!(%address, "listening");
        Ok(Self {
            listener,
            address,
            router,
            engine,
            section,
            fohmixer,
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

/// The value of our cookie.
fn cookie(headers: &HeaderMap) -> Option<&str> {
    let cookies = headers.get_all(header::COOKIE).into_iter();
    let mut pairs = cookies
        .filter_map(|cookies| cookies.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='));
    pairs.find(|(name, _)| *name == COOKIE).map(|(_, v)| v)
}

fn set_cookie(value: &str, seconds: u64) -> [(HeaderName, String); 1] {
    let cookie = format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={seconds}");
    [(header::SET_COOKIE, cookie)]
}

impl Shared {
    fn is_in(&self, headers: &HeaderMap) -> bool {
        cookie(headers).is_some_and(|value| self.login.is_in(value))
    }

    /// Waits until the login in `headers` is over.
    async fn logged_out(&self, headers: &HeaderMap) {
        let mut look = tokio::time::interval(THERE);
        while self.is_in(headers) {
            look.tick().await;
        }
    }

    /// Why whoever sent `headers` gets no WebSocket.
    fn refuses(&self, headers: &HeaderMap) -> Option<Response> {
        let refused = if !from_our_page(headers) {
            StatusCode::FORBIDDEN
        } else if !self.is_in(headers) {
            StatusCode::UNAUTHORIZED
        } else {
            return None;
        };
        Some(refused.into_response())
    }
}

#[derive(Deserialize)]
struct Pin {
    pin: String,
}

async fn enter(
    State(shared): State<Shared>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Json(Pin { pin }): Json<Pin>,
) -> Response {
    let login = Arc::clone(&shared.login);
    let entered = tokio::task::spawn_blocking(move || login.enter(from.ip(), &pin)).await;
    match entered {
        // A year; the server ends it earlier when nobody uses it.
        Ok(Ok(value)) => (StatusCode::NO_CONTENT, set_cookie(&value, 365 * 86_400)).into_response(),
        Ok(Err(Refusal::Wrong)) => StatusCode::UNAUTHORIZED.into_response(),
        Ok(Err(Refusal::NoPin)) => StatusCode::CONFLICT.into_response(),
        Ok(Err(Refusal::Wait(rest))) => {
            let seconds = rest.as_secs() + 1;
            let after = [(header::RETRY_AFTER, seconds.to_string())];
            (StatusCode::TOO_MANY_REQUESTS, after).into_response()
        }
        Err(error) => {
            tracing::error!(%error, "a login failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn leave(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(value) = cookie(&headers) {
        shared.login.leave(value);
    }
    (StatusCode::NO_CONTENT, set_cookie("", 0)).into_response()
}

/// Whether the browser is logged in. Not being so is no fault, which a browser
/// would make of a refusal.
async fn session(State(shared): State<Shared>, headers: HeaderMap) -> Json<bool> {
    Json(shared.is_in(&headers))
}

/// Whether a WebSocket is asked for by a page of ours: a browser says which
/// page it is, and sends our cookie for others too.
fn from_our_page(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let Some(origin) = text(header::ORIGIN) else {
        return true;
    };
    let host = origin.split_once("://").map(|(_, host)| host);
    host.is_some() && host == text(header::HOST)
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
                () = shared.logged_out(&headers) => Ok(()),
            };
        })
}

/// Sends a page the headphones until it goes: every packet, and why there is
/// none.
async fn let_hear(socket: &mut WebSocket, shared: &Shared) -> Result<(), axum::Error> {
    let mut heard = shared.phones.listen().map_err(axum::Error::new)?;
    let mut pulse = Pulse::new();
    loop {
        let heard = tokio::select! {
            heard = heard.recv() => heard,
            said = socket.recv() => match said.transpose()? {
                Some(Message::Close(_)) | None => return Ok(()),
                Some(_) => {
                    pulse.heard();
                    continue;
                }
            },
            there = pulse.beat() => {
                if !there {
                    return Ok(());
                }
                send(socket, ping()).await?;
                continue;
            }
        };
        let message = match heard {
            Ok(Heard::Packet(packet)) => Message::Binary(packet),
            Ok(Heard::Nothing(why)) => text(&why),
            // The page was too slow for them.
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return Ok(()),
        };
        send(socket, message).await?;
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
    let Ok(ToWindow::Show { insert, plugin }) = serde_json::from_str(&first) else {
        tracing::warn!(who, "a page does not say which window it wants");
        return;
    };
    let of = Of { insert, plugin };
    let view = match open_window(&mut socket, &shared, &who, &of).await {
        Ok(view) => view,
        Err(why) => {
            let _ = send(&mut socket, text(&FromWindow::Ended { why })).await;
            return;
        }
    };
    tracing::info!(who, ?of, "a plug-in's window is shown");
    let ended = tokio::select! {
        ended = work_window(&mut socket, &view) => ended,
        () = shared.logged_out(&headers) => Ok(Some(Ended::LoggedOut)),
    };
    match ended {
        Ok(Some(why)) => {
            let why = view.why(why);
            tracing::info!(who, ?of, ?why, "a plug-in's window is not shown any more");
            // Before it is closed, which may take a while. The page may be gone.
            let _ = send(&mut socket, text(&FromWindow::Ended { why })).await;
        }
        Ok(None) => tracing::info!(who, ?of, "a plug-in's window is left"),
        Err(error) => tracing::info!(who, ?of, %error, "a plug-in's window is left"),
    }
    shared.windows.leave(&who, view).await;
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
    let mut opening = pin!(shared.windows.show(who, of));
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
    // Simple kinds, which can always be written.
    Message::Text(serde_json::to_string(message).unwrap_or_default().into())
}

/// A browser answers it by itself.
fn ping() -> Message {
    Message::Ping(Bytes::new())
}

/// Sends the pictures and does what comes back, until the page goes, which is
/// nothing, or the pictures end, which is why.
async fn work_window(socket: &mut WebSocket, view: &View) -> Result<Option<Ended>, axum::Error> {
    let mut look = view.look();
    let mut reader = Reader::default();
    let mut pulse = Pulse::new();
    loop {
        // Apart from the sending: the lock is the pictures' too.
        let now = look.borrow_and_update().clone();
        match now {
            Look::Now(picture) if reader.takes(picture.number) => {
                reader.sent(picture.number);
                send(socket, Message::Binary(bytes(&picture))).await?;
            }
            Look::Ended(why) => return Ok(Some(why)),
            Look::Now(_) | Look::Coming => {}
        }
        let said = tokio::select! {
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
        match window::input(&said).map_or(Ok(None), |input| view.act(&input)) {
            Ok(None) => {}
            Ok(Some(why)) => send(socket, text(&FromWindow::Missed { why })).await?,
            Err(why) => return Ok(Some(why)),
        }
    }
}

/// A picture as it goes to the page.
fn bytes(picture: &Picture) -> Bytes {
    let head = PictureHead {
        number: picture.number,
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
        shared.logged_out(&headers).await;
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
            let begun = engine.begin(&who, ask.command).await;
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
/// what is in them, and a font never changes. The others are asked for each
/// time, or a new page would run with an old part of itself.
fn keep(path: &str) -> &'static str {
    let name = path.rsplit_once('.').map_or(path, |(name, _)| name);
    let name = name.strip_suffix("_bg").unwrap_or(name);
    let is_named_by_content = name.rsplit_once('-').is_some_and(|(_, hash)| {
        hash.len() >= 12 && hash.bytes().all(|digit| digit.is_ascii_hexdigit())
    });
    if is_named_by_content || path.starts_with("fonts/") {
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

    fn headers(pairs: &[(HeaderName, &'static str)]) -> HeaderMap {
        let pairs = pairs.iter().cloned();
        pairs
            .map(|(name, value)| (name, HeaderValue::from_static(value)))
            .collect()
    }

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
        let sent = bytes(&picture);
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
    fn our_cookie_is_found_among_others() {
        let of = |text| headers(&[(header::COOKIE, text)]);
        assert_eq!(cookie(&of("a=b; smixer=12; c=d")), Some("12"));
        assert_eq!(cookie(&of("xsmixer=12")), None);
        assert_eq!(cookie(&HeaderMap::new()), None);
    }

    #[test]
    fn a_page_of_somebody_else_gets_no_socket() {
        let from = |origin| {
            from_our_page(&headers(&[
                (header::HOST, "mixer:8490"),
                (header::ORIGIN, origin),
            ]))
        };
        assert!(from("http://mixer:8490") && from("https://mixer:8490"));
        assert!(!from("http://mixer") && !from("http://evil") && !from("null"));
        assert!(from_our_page(&HeaderMap::new()), "no browser");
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
            "fonts/barlow-latin-600-normal.woff2",
        ] {
            assert_ne!(keep(kept), "no-cache", "{kept}");
        }
    }
}
