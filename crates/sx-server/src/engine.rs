//! The connection to the engine. It is made again and again until it stands,
//! and an engine that does not run is started when the site says how.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::Utf8Bytes;
use iem_engine_proto::{FrameError, MAX_FRAME, negotiate, write_frame};
use sx_proto::{
    Command, Desk, EngineView, Fader, FromEngine, History, KNOWS_ALONE, LiveView, PROTO,
    ServerView, SourceId, State, Status, ToEngine, ToPage, Values,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::last::Last;
use crate::lately::Lately;
use crate::lock;
use crate::regular::Regular;

/// Between two tries to connect.
const AGAIN: Duration = Duration::from_millis(500);
/// The engine tells values 15 times a second: after this it is not there.
const SILENT: Duration = Duration::from_secs(5);
/// From this loudness on something is heard, in LUFS, as fohmixer has it.
const SOUNDS: f32 = -45.0;
/// How long an engine that was started may take before it is started again.
const STARTING: Duration = Duration::from_secs(20);
/// How long an answer may take: a plug-in's window takes seconds to open.
const ANSWER: Duration = Duration::from_secs(20);
/// The same for what all plug-ins have to do their part of: they are loaded
/// anew, and are given a minute for it.
const ALL_ANSWER: Duration = Duration::from_secs(90);
/// News that wait for a page that is slow.
const WAITING: usize = 64;

/// What is known of the engine now.
#[derive(Clone, Default)]
pub struct Told {
    pub server: ServerView,
    pub desk: Option<Desk>,
    pub state: Option<State>,
    pub status: Option<Status>,
    /// The levels, and when they came. There are none while it is switched off.
    pub values: Option<(Instant, Values)>,
}

/// Something new, and the same as it goes to a page.
#[derive(Clone)]
pub struct News {
    pub message: Arc<ToPage>,
    pub text: Utf8Bytes,
}

impl News {
    fn new(message: ToPage) -> Option<Self> {
        let text = serde_json::to_string(&message)
            .inspect_err(|error| tracing::error!(%error, "a message could not be made"))
            .ok()?;
        Some(Self {
            message: Arc::new(message),
            text: text.into(),
        })
    }
}

/// Where the answer to a change goes: done, or why not.
pub type Answer = oneshot::Sender<Result<(), String>>;

struct Asked {
    by: String,
    command: Command,
    answer: Answer,
}

/// What goes to the engine.
enum Word {
    Do(Asked),
    /// See [`ToEngine::Alone`].
    Alone(Vec<SourceId>),
}

/// Whether an engine of this version understands [`ToEngine::Alone`].
fn knows_alone(version: &str) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) else {
        return false;
    };
    (major, minor) >= KNOWS_ALONE
}

/// The engine, for everyone in the server.
pub struct Engine {
    /// Behind one lock with the sending of news, so that whoever begins to
    /// listen misses nothing.
    told: Mutex<Told>,
    news: broadcast::Sender<News>,
    asks: Mutex<Option<mpsc::Sender<Word>>>,
    mixes: watch::Sender<bool>,
    regular: Mutex<Regular>,
    lately: Mutex<Lately>,
}

impl Engine {
    /// `mix`: the faders a service is run with. `last`: how the mixer was, for
    /// as long as no engine tells how it is.
    pub fn new(mix: Vec<Fader>, last: Option<Last>) -> Arc<Self> {
        let (desk, state) = last.map(|last| (last.desk, last.state)).unzip();
        let told = Told {
            server: ServerView {
                version: env!("CARGO_PKG_VERSION").into(),
                mix,
                ..ServerView::default()
            },
            desk,
            state,
            ..Told::default()
        };
        Arc::new(Self {
            told: Mutex::new(told),
            news: broadcast::channel(WAITING).0,
            asks: Mutex::default(),
            mixes: watch::Sender::new(false),
            regular: Mutex::default(),
            lately: Mutex::default(),
        })
    }

    /// Whether the engine mixes. Only while it does, it takes changes of the
    /// mix.
    pub fn mixes(&self) -> watch::Receiver<bool> {
        self.mixes.subscribe()
    }

    pub fn told(&self) -> Told {
        lock(&self.told).clone()
    }

    /// Somebody speaks into these sources and into no other. It is said again
    /// every second, so that nothing is lost when it does not come through; an
    /// engine from before is not told, it would hang up.
    pub fn tell_alone(&self, sources: Vec<SourceId>) {
        let knows = {
            let told = lock(&self.told);
            let engine = told.server.engine.as_ref();
            engine.is_some_and(|engine| knows_alone(&engine.version))
        };
        if let Some(asks) = lock(&self.asks).as_ref().filter(|_| knows) {
            let _ = asks.try_send(Word::Alone(sources));
        }
    }

    /// How loud the stream was in the three seconds before `now`, in LUFS;
    /// nothing while it is silent, or no engine says it.
    pub fn stream_loud(&self, now: Instant) -> Option<f32> {
        let told = lock(&self.told);
        let (when, values) = told.values.as_ref()?;
        let loud = values.stream.sound.loud.short_term;
        loud.filter(|_| now.saturating_duration_since(*when) < SILENT)
    }

    /// Whether something is heard now in one of these strips, muted or not, or
    /// may be: of what is not told nobody knows.
    pub fn sounds(&self, strips: &[String], now: Instant) -> bool {
        let told = lock(&self.told);
        let (Some(desk), Some((when, values))) = (&told.desk, &told.values) else {
            return !strips.is_empty();
        };
        let is_old = now.saturating_duration_since(*when) >= SILENT;
        let there = desk.strips.iter().zip(&values.strips);
        let mut asked = there.filter(|(strip, _)| strips.contains(&strip.id));
        (is_old && !strips.is_empty())
            || asked.any(|(_, it)| it.sound.input.momentary.is_some_and(|loud| loud >= SOUNDS))
    }

    /// Has `read` look at it, where a copy would be too much.
    pub fn look<T>(&self, read: impl FnOnce(&Told) -> T) -> T {
        read(&lock(&self.told))
    }

    /// The mixer as it is, or was last.
    pub fn last(&self) -> Option<Last> {
        let told = lock(&self.told);
        Some(Last {
            desk: told.desk.clone()?,
            state: told.state.clone()?,
        })
    }

    /// Everything as it is now, and whatever is new from now on.
    pub fn listen(&self) -> (Vec<News>, broadcast::Receiver<News>) {
        let told = lock(&self.told);
        let news = self.news.subscribe();
        let now = told.clone();
        let history = lock(&self.lately).history().clone();
        drop(told);
        let messages = [
            Some(ToPage::Server(now.server)),
            now.desk.map(ToPage::Desk),
            now.state.map(ToPage::State),
            now.status.map(ToPage::Status),
            // Nothing is known before an engine is there.
            (history != History::default()).then_some(ToPage::History(history)),
        ];
        let now = messages.into_iter().flatten().filter_map(News::new);
        (now.collect(), news)
    }

    /// The server and its engine as they are now, as it goes to a page.
    pub fn server_now(&self) -> Option<Utf8Bytes> {
        let server = lock(&self.told).server.clone();
        Some(News::new(ToPage::Server(server))?.text)
    }

    /// Has the engine do something: done, or why not.
    pub async fn ask(&self, by: &str, command: Command) -> Result<(), String> {
        self.begin(by, command).await?.wait().await
    }

    /// Hands a change to the engine. What is handed over one after the other is
    /// done one after the other; the answer may take longer.
    pub async fn begin(&self, by: &str, command: Command) -> Result<Pending, String> {
        let gone = || "the engine does not run".to_owned();
        let asks = lock(&self.asks).clone().ok_or_else(gone)?;
        let (answer, answered) = oneshot::channel();
        let patience = patience(&command);
        let asked = Asked {
            by: by.to_owned(),
            command,
            answer,
        };
        asks.send(Word::Do(asked)).await.map_err(|_| gone())?;
        Ok(Pending {
            answered,
            patience,
            whose: "the engine",
        })
    }

    fn tell(&self, message: ToPage) {
        if let Some(news) = News::new(message) {
            self.hand_on(&mut lock(&self.told), news);
        }
    }

    /// Says what the faders are while the engine does not mix, and cannot say it.
    pub fn stand_in(&self, set: impl FnOnce(&mut State)) {
        let mut told = lock(&self.told);
        let Some(old) = told.state.as_ref().filter(|_| !*self.mixes.borrow()) else {
            return;
        };
        let mut state = old.clone();
        set(&mut state);
        if *old != state
            && let Some(news) = News::new(ToPage::State(state))
        {
            self.hand_on(&mut told, news);
        }
    }

    /// Ableton Live is there beside the engine, or leads now, or is gone.
    pub fn tell_live(&self, live: Option<LiveView>) {
        self.tell_server(|server| server.live = live);
    }

    fn tell_server(&self, set: impl FnOnce(&mut ServerView)) {
        let mut told = lock(&self.told);
        let mut server = told.server.clone();
        set(&mut server);
        if told.server != server
            && let Some(news) = News::new(ToPage::Server(server))
        {
            self.hand_on(&mut told, news);
        }
    }

    fn hand_on(&self, told: &mut Told, news: News) {
        let mut more = None;
        match &*news.message {
            ToPage::Server(server) => told.server = server.clone(),
            ToPage::Desk(desk) => told.desk = Some(desk.clone()),
            ToPage::State(state) => {
                told.state = Some(state.clone());
                if let Some(desk) = &told.desk {
                    more = lock(&self.lately).set(Instant::now(), desk, state);
                }
            }
            ToPage::Status(status) => {
                if status.dante.is_none() {
                    told.values = None;
                    lock(&self.regular).rest();
                }
                self.mixes_now(status.dante.is_some());
                told.status = Some(status.clone());
            }
            ToPage::Values(values) => {
                let now = Instant::now();
                told.values = Some((now, values.clone()));
                self.heard(now);
                if let (Some(desk), Some(state)) = (&told.desk, &told.state) {
                    more = lock(&self.lately).hear(now, desk, state, values);
                }
            }
            ToPage::History(_) | ToPage::Heard(_) | ToPage::Done { .. } => {}
        }
        // Without a listener nobody needs it.
        let _ = self.news.send(news);
        if let Some(more) = more.and_then(News::new) {
            let _ = self.news.send(more);
        }
    }

    fn heard(&self, now: Instant) {
        let Some(told) = lock(&self.regular).hear(now) else {
            return;
        };
        let longest_ms = told.longest.as_secs_f64() * 1000.0;
        if told.busy == 0 {
            tracing::info!(longest_ms, "the engine was heard in time");
        } else {
            let busy = told.busy;
            tracing::warn!(longest_ms, busy, "fohmixer sees the mixer as busy at times");
        }
    }

    fn mixes_now(&self, now: bool) {
        self.mixes
            .send_if_modified(|mixes| std::mem::replace(mixes, now) != now);
    }

    fn tell_engine(&self, engine: Option<EngineView>) {
        if engine.is_none() {
            self.mixes_now(false);
            lock(&self.regular).rest();
            let mut told = lock(&self.told);
            told.status = None;
            told.values = None;
        }
        self.tell_server(|server| server.engine = engine);
    }

    /// Keeps the connection to the engine on `port`. `start` is the command
    /// that starts it.
    pub async fn keep(self: Arc<Self>, port: u16, start: Vec<String>) {
        let mut started: Option<Instant> = None;
        let mut starting: Option<JoinHandle<()>> = None;
        let mut last = String::new();
        loop {
            match TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await {
                Ok(stream) => {
                    started = None;
                    let ended = self.talk(stream).await;
                    *lock(&self.asks) = None;
                    self.tell_engine(None);
                    let error = ended.err().unwrap_or(FrameError::Closed).to_string();
                    if error != last {
                        tracing::warn!(error, "no engine");
                        last = error;
                    }
                }
                Err(error) => {
                    let error = error.to_string();
                    if error != last {
                        tracing::warn!(error, "no engine");
                        last = error;
                    }
                    let time = started.is_none_or(|at| at.elapsed() >= STARTING);
                    if time && starting.as_ref().is_none_or(JoinHandle::is_finished) {
                        started = Some(Instant::now());
                        // It may hang, and something else may start the engine.
                        starting = Some(tokio::spawn(run(start.clone())));
                    }
                }
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// Talks with the engine until it is gone.
    async fn talk(&self, stream: TcpStream) -> Result<(), FrameError> {
        stream.set_nodelay(true)?;
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let hello = ToEngine::Hello {
            proto: PROTO,
            who: "server".into(),
        };
        writer.write_all(&frame(&hello)?).await?;
        let refused = |why: &str| FrameError::Io(std::io::Error::other(why.to_owned()));
        let Some(FromEngine::Hello {
            proto,
            version,
            run,
        }) = read(&mut reader).await?
        else {
            return Err(refused("it does not greet"));
        };
        // It says the version it speaks with us, or its own when there is none.
        if negotiate(PROTO, proto) != Some(proto) {
            return Err(refused("it speaks another version"));
        }
        // Whoever hears that it is there may ask at once.
        let (asks, mut asked) = mpsc::channel::<Word>(16);
        *lock(&self.asks) = Some(asks);
        tracing::info!(version, run, "the engine is there");
        self.tell_engine(Some(EngineView { version, run }));

        let answers = Mutex::new(HashMap::<u64, Answer>::new());
        let write = async {
            let mut id = 0;
            while let Some(word) = asked.recv().await {
                let ask = match word {
                    Word::Do(ask) => ask,
                    Word::Alone(sources) => {
                        writer
                            .write_all(&frame(&ToEngine::Alone { sources })?)
                            .await?;
                        continue;
                    }
                };
                id += 1;
                let message = ToEngine::Do {
                    id,
                    by: ask.by,
                    command: ask.command,
                };
                {
                    let mut answers = lock(&answers);
                    // Those nobody waits for any more.
                    answers.retain(|_, answer| !answer.is_closed());
                    answers.insert(id, ask.answer);
                }
                writer.write_all(&frame(&message)?).await?;
            }
            Ok::<(), FrameError>(())
        };
        let read = async {
            loop {
                match read(&mut reader).await? {
                    Some(FromEngine::Done { id, error }) => {
                        if let Some(answer) = lock(&answers).remove(&id) {
                            // Whoever asked may have gone.
                            let _ = answer.send(error.map_or(Ok(()), Err));
                        }
                    }
                    Some(FromEngine::Desk(desk)) => self.tell(ToPage::Desk(desk)),
                    Some(FromEngine::State(state)) => self.tell(ToPage::State(state)),
                    Some(FromEngine::Values(values)) => self.tell(ToPage::Values(values)),
                    Some(FromEngine::Status(status)) => self.tell(ToPage::Status(status)),
                    Some(FromEngine::Hello { .. }) | None => {}
                }
            }
        };
        tokio::select! {
            ended = write => ended,
            ended = read => ended,
        }
    }
}

/// A change that was handed to the engine, or to Live.
pub struct Pending {
    answered: oneshot::Receiver<Result<(), String>>,
    patience: Duration,
    whose: &'static str,
}

/// How long the answer may take.
fn patience(command: &Command) -> Duration {
    match command {
        Command::SaveTuning
        | Command::Compare { .. }
        | Command::UseSaved
        | Command::EndLearning { keep: true } => ALL_ANSWER,
        _ => ANSWER,
    }
}

impl Pending {
    /// A change that Ableton Live was given instead.
    pub fn of_live(answered: oneshot::Receiver<Result<(), String>>) -> Self {
        Self {
            answered,
            patience: ANSWER,
            whose: "Ableton Live",
        }
    }

    pub async fn wait(self) -> Result<(), String> {
        match timeout(self.patience, self.answered).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("{} ended before it answered", self.whose)),
            Err(_) => Err(format!("{} did not answer", self.whose)),
        }
    }
}

fn frame(message: &ToEngine) -> Result<Vec<u8>, FrameError> {
    let mut frame = Vec::new();
    write_frame(&mut frame, message)?;
    Ok(frame)
}

/// The next message; `None` for one that this server does not know.
async fn read(reader: &mut (impl AsyncReadExt + Unpin)) -> Result<Option<FromEngine>, FrameError> {
    let silent = || std::io::Error::new(std::io::ErrorKind::TimedOut, "it says nothing any more");
    let body = async {
        let length = reader.read_u32_le().await? as usize;
        if length > MAX_FRAME {
            return Err(std::io::Error::other("a message is too long"));
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;
        Ok(body)
    };
    let body = timeout(SILENT, body).await.map_err(|_| silent())??;
    Ok(serde_json::from_slice(&body)
        .inspect_err(|error| tracing::debug!(%error, "a message this server does not know"))
        .ok())
}

/// Windows opens no console window for the command.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Runs the command that starts the engine.
async fn run(command: Vec<String>) {
    let Some((program, arguments)) = command.split_first() else {
        return;
    };
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    match command.status().await {
        Ok(status) if status.success() => tracing::info!("the engine is started"),
        Ok(status) => tracing::error!(%status, "the engine was not started"),
        Err(error) => tracing::error!(%error, program, "the engine was not started"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_engine_that_understands_it_is_told_who_speaks() {
        for (version, wanted) in [
            ("0.17.9", false),
            ("0.18.0", true),
            ("0.20.1", true),
            ("1.0.0", true),
            ("", false),
            ("x.18", false),
            ("0", false),
        ] {
            assert_eq!(knows_alone(version), wanted, "{version}");
        }
    }

    #[test]
    fn the_stream_is_as_loud_as_it_was_told_lately() {
        let engine = Engine::new(Vec::new(), None);
        let now = Instant::now();
        assert_eq!(engine.stream_loud(now), None);
        let mut values = Values::default();
        values.stream.sound.loud.short_term = Some(-26.0);
        lock(&engine.told).values = Some((now, values));
        let at = |ms| engine.stream_loud(now + Duration::from_millis(ms));
        assert_eq!(
            (at(0), at(4_999), at(5_000)),
            (Some(-26.0), Some(-26.0), None)
        );
    }

    #[test]
    fn a_strip_sounds_until_it_is_known_that_it_does_not() {
        let engine = Engine::new(Vec::new(), None);
        let now = Instant::now();
        let asked = |ids: &[&str], ms| {
            let ids: Vec<_> = ids.iter().map(|id| (*id).to_owned()).collect();
            engine.sounds(&ids, now + Duration::from_millis(ms))
        };
        // Nothing is asked for, and nothing is told.
        assert_eq!((asked(&[], 0), asked(&["film"], 0)), (false, true));
        let strip = |id: &str| sx_proto::StripView {
            id: id.into(),
            ..Default::default()
        };
        let louds = [Some(-45.1), Some(-45.0), None];
        let strips = louds.map(|loud| {
            let mut strip = sx_proto::StripValues::default();
            strip.sound.input.momentary = loud;
            strip
        });
        {
            let mut told = lock(&engine.told);
            told.desk = Some(Desk {
                strips: ["soft", "film", "still"].map(strip).into(),
                ..Desk::default()
            });
            let values = Values {
                strips: strips.into(),
                ..Values::default()
            };
            told.values = Some((now, values));
        }
        assert!(asked(&["film"], 0) && asked(&["still", "film"], 0));
        assert!(!asked(&["soft", "still"], 4_999) && !asked(&[], 5_000));
        assert!(asked(&["soft"], 5_000));
    }

    #[test]
    fn whoever_loads_plug_ins_is_waited_for_longer() {
        // As long as the engine's own bound for a start, and what follows it.
        let long = [
            Command::SaveTuning,
            Command::Compare { saved: true },
            Command::UseSaved,
            Command::EndLearning { keep: true },
        ];
        assert!(long.iter().all(|it| patience(it) > Duration::from_secs(60)));
        let nothing = Command::EndLearning { keep: false };
        for short in [Command::MeasureAgain, nothing] {
            assert_eq!(patience(&short), ANSWER);
        }
    }

    #[tokio::test]
    async fn a_message_has_its_bound() {
        let of = |length: usize| {
            let mut bytes = (length as u32).to_le_bytes().to_vec();
            // No message this server knows.
            bytes.resize(4 + MAX_FRAME, b' ');
            bytes
        };
        assert_eq!(read(&mut &*of(MAX_FRAME)).await.unwrap(), None);
        let error = read(&mut &*of(MAX_FRAME + 1)).await.unwrap_err();
        assert!(error.to_string().contains("too long"), "{error}");
    }
}
