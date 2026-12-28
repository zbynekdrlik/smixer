//! Records channels of a Dante network, each into a file of its own, tells how
//! much later one of them is in another (#6), and sends a recording again (#9).

use std::error::Error;
use std::io::Write;
use std::ops::Range;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use chrono::{DateTime, Days, Local, NaiveTime, TimeZone};
use clap::{Args, Parser, Subcommand};
use sx_dante::compare::difference::difference;
use sx_dante::compare::{Answer, FARTHEST, compare};
use sx_dante::device::{State, Transmitting};
use sx_dante::play::{Played, Player};
use sx_dante::record::{
    Channel, End, Hole, Plan, Progress, Recorder, Recording, clock_moment, clock_time,
};
use sx_dante::{Section, Status};
use tracing_subscriber::EnvFilter;

/// How often it is told how the recording goes.
const TELL: u32 = 10;

#[derive(Parser)]
#[command(
    version,
    about = "Records channels of a Dante network, compares recorded channels and plays them"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Receives the channels of a site file and writes each into a WAV file, until Ctrl-C
    Record(RecordArgs),
    /// Tells how much later the second recorded channel is than the first
    Compare(CompareArgs),
    /// Tells how the second recording of a mix differs from the first: in level, in every octave, and where one is silent or not the same sound
    Difference(DifferenceArgs),
    /// Sends a recording once, all channels in step: each transmit channel of the site file takes the recorded one with its label
    Play(PlayArgs),
}

#[derive(Args)]
struct RecordArgs {
    /// The site file; its [dante] section says what is received
    #[arg(long)]
    site: PathBuf,
    /// The recording gets a folder of its own in here, named by the time
    #[arg(long)]
    out: PathBuf,
    /// How long to record, such as `90s` or `1h 30m`, once there is a clock on the network
    #[arg(long = "for", value_name = "DURATION", conflicts_with = "until", value_parser = humantime::parse_duration)]
    length: Option<Duration>,
    /// The time of day at which it ends, the next one to come
    #[arg(long, value_name = "HH:MM", value_parser = time_of_day)]
    until: Option<NaiveTime>,
    /// The gigabytes that stay free on the disk: the recording ends before
    #[arg(long, value_name = "GB", default_value_t = 2)]
    keep_free: u64,
}

#[derive(Args)]
struct PlayArgs {
    /// The site file; its [dante] section says what is sent
    #[arg(long)]
    site: PathBuf,
    /// The recording's folder
    #[arg(long, value_name = "FOLDER")]
    from: PathBuf,
    /// From the beginning again, until Ctrl-C
    #[arg(long)]
    again: bool,
}

#[derive(Args)]
struct CompareArgs {
    /// The earlier one: a mono WAV file, or with --in a channel's label or number
    first: String,
    /// The later one, such as the stream that carries the first
    second: String,
    /// The recording's folder
    #[arg(long = "in", value_name = "FOLDER")]
    folder: Option<PathBuf>,
    /// The largest offset looked for, in seconds, both ways
    #[arg(long, value_name = "SECONDS", default_value_t = FARTHEST)]
    farthest: f64,
}

#[derive(Args)]
struct DifferenceArgs {
    #[command(flatten)]
    both: CompareArgs,
    /// So many frames the second is behind the first; without it, it is looked for
    #[arg(long, value_name = "FRAMES", allow_negative_numbers = true)]
    later: Option<i64>,
}

fn time_of_day(text: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(text, "%H:%M").map_err(|_| "not a time such as 21:30".to_string())
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    let done = match Cli::parse().command {
        Command::Record(args) => record(&args),
        Command::Compare(args) => compare_channels(&args).map(|offset| match offset {
            Some(_) => ExitCode::SUCCESS,
            None => ExitCode::FAILURE,
        }),
        Command::Difference(args) => differ(&args),
        Command::Play(args) => play(&args),
    };
    done.unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::FAILURE
    })
}

/// Prints a line. A recording does not end because nobody reads its output.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn record(args: &RecordArgs) -> Result<ExitCode, Box<dyn Error>> {
    let section = Section::read(&args.site)?;
    let now = Local::now();
    let until = args.until.map(|time| next(&now, time)).transpose()?;
    let length = match &until {
        Some(until) => Some((*until - now).to_std()?),
        None => args.length,
    };
    let frames =
        length.map(|length| (length.as_secs_f64() * f64::from(section.rate)).ceil() as u64);
    let folder = args.out.join(now.format("%Y-%m-%d_%H-%M-%S").to_string());
    let (stop, stopped) = channel();
    // Before the start, so that nothing it interrupts is left open.
    ctrlc::set_handler(move || {
        let _ = stop.send(());
    })?;
    let recorder = Recorder::start(
        &section,
        &Plan {
            folder: folder.clone(),
            frames,
            keep_free: args.keep_free.saturating_mul(1_000_000_000),
        },
    )?;
    say(&format!("recording into {}", folder.display()));
    if let Some(until) = &until {
        say(&format!("until {}", until.format("%d.%m.%Y %H:%M")));
    }
    follow(&recorder, &stopped, until.as_ref());
    let recording = recorder.stop()?;
    say(&ended(&recording));
    Ok(match recording.ended {
        Some(End::Stopped | End::Length) => ExitCode::SUCCESS,
        // Shorter than it was to be.
        _ => ExitCode::FAILURE,
    })
}

fn play(args: &PlayArgs) -> Result<ExitCode, Box<dyn Error>> {
    let section = Section::read(&args.site)?;
    let (stop, stopped) = channel();
    ctrlc::set_handler(move || {
        let _ = stop.send(());
    })?;
    let player = Player::start(&section, &args.from, args.again)?;
    let mut last = None;
    for second in (0..TELL).cycle() {
        // The last of the sound is still on its way when all of it is played.
        let ended = player.ended();
        match stopped.recv_timeout(Duration::from_secs(1)) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
        }
        let (status, played) = player.status();
        let state = Some((state(&status), unheard(&status)));
        if ended || second == TELL - 1 || state != last {
            say(&played_line(&status, played));
            last = state;
        }
        if ended {
            break;
        }
    }
    player.stop()?;
    Ok(ExitCode::SUCCESS)
}

fn played_line(status: &Status, played: Played) -> String {
    let time = |frames| clock_time(Duration::from_secs(frames / u64::from(status.rate)));
    let unheard = match &unheard(status)[..] {
        [] => String::new(),
        labels => format!("; nobody receives `{}`", labels.join("`, `")),
    };
    format!(
        "{} of {}{}, {} blocks missed, {} frames read too late{unheard}{}",
        time(played.frames),
        time(played.of),
        hindrance(status),
        status.blocks.lost,
        played.late,
        trouble(status),
    )
}

/// The channels that nobody receives.
fn unheard(status: &Status) -> Vec<String> {
    let nobody = |channel: &&Transmitting| channel.receivers == 0;
    let labels = status.transmit.iter().filter(nobody);
    labels.map(|channel| channel.label.clone()).collect()
}

/// The next `time` of day after `now`.
fn next<Z: TimeZone>(now: &DateTime<Z>, time: NaiveTime) -> Result<DateTime<Z>, String> {
    (0..=2)
        .filter_map(|days| {
            let day = now.date_naive().checked_add_days(Days::new(days))?;
            // The hour a change to summer time leaves out is not there.
            now.timezone()
                .from_local_datetime(&day.and_time(time))
                .earliest()
        })
        .find(|at| at > now)
        .ok_or_else(|| format!("there is no {} in the next days", time.format("%H:%M")))
}

/// Tells how the recording goes until it ends or is to end.
fn follow(recorder: &Recorder, stopped: &Receiver<()>, until: Option<&DateTime<Local>>) {
    let mut last = None;
    for second in (0..TELL).cycle() {
        match stopped.recv_timeout(Duration::from_secs(1)) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
        }
        if recorder.ended() || until.is_some_and(|until| Local::now() >= *until) {
            return;
        }
        let (status, progress) = recorder.status();
        let state = Some(state(&status));
        if second == TELL - 1 || state != last {
            say(&line(&status, &progress));
            last = state;
        }
    }
}

/// What is told at once when it changes: the device's state and which channels
/// come in.
fn state(status: &Status) -> (State, bool, Vec<bool>) {
    (
        status.state,
        status.clock.as_ref().is_some_and(|clock| clock.ready),
        status.receive.iter().map(|c| c.receiving).collect(),
    )
}

/// Why nothing goes over the network yet.
fn hindrance(status: &Status) -> &'static str {
    match (&status.state, &status.clock) {
        (State::Running, Some(clock)) if clock.ready => "",
        (State::Running, _) => ", no clock on the network yet",
        (State::Waiting, _) => ", waiting for the network interface",
        (State::Retrying, _) => ", the device did not start and is tried again",
    }
}

fn trouble(status: &Status) -> String {
    let error = status.error.as_ref().or(status.blocks.failed.as_ref());
    error.map_or(String::new(), |error| format!("; last error: {error}"))
}

fn line(status: &Status, progress: &Progress) -> String {
    let clock = hindrance(status);
    let silent: Vec<String> = (status.receive.iter())
        .filter(|channel| !channel.receiving)
        .map(|channel| {
            let why = channel.subscription.unwrap_or("not subscribed");
            format!("`{}` ({why})", channel.label)
        })
        .collect();
    let silent = if silent.is_empty() {
        String::new()
    } else {
        format!("; nothing from {}", silent.join(", "))
    };
    let error = trouble(status);
    let seconds = progress.frames / u64::from(status.rate);
    format!(
        "{}{clock}: {} of {} channels come in, most lost by one {} frames{}{silent}{error}",
        clock_time(Duration::from_secs(seconds)),
        status.receive.iter().filter(|c| c.receiving).count(),
        status.receive.len(),
        progress.lost.iter().max().unwrap_or(&0),
        progress.free_bytes.map_or(String::new(), |free| {
            format!(", {} GB free", free / 1_000_000_000)
        }),
    )
}

fn ended(recording: &Recording) -> String {
    let why = match recording.ended {
        Some(End::Stopped) => "stopped",
        Some(End::Length) => "it has its length",
        Some(End::Full) => "a WAV file holds no more: it ENDED EARLY",
        Some(End::Disk) => "the disk is full: it ENDED EARLY",
        Some(End::Failed) | None => "it FAILED",
    };
    let length = Duration::from_secs(recording.frames / u64::from(recording.rate));
    let channels: String = (recording.channels.iter())
        .map(|channel| format!("\n  {}: {} frames lost", channel.file, channel.lost))
        .collect();
    format!("{} recorded, {why}{channels}", clock_time(length))
}

/// The two files that are asked for, and what is known of their holes.
struct Both {
    files: [PathBuf; 2],
    /// What the recorder lost.
    holes: [Vec<Range<u64>>; 2],
    /// What else there is to tell.
    remarks: Vec<String>,
}

fn both(args: &CompareArgs) -> Result<Both, Box<dyn Error>> {
    let asked = [&args.first, &args.second];
    let Some(folder) = &args.folder else {
        return Ok(Both {
            files: asked.map(PathBuf::from),
            holes: [vec![], vec![]],
            remarks: vec![],
        });
    };
    let list = Recording::read(folder)?;
    let channels = [list.channel(asked[0])?, list.channel(asked[1])?];
    let own = |channel| {
        let holes = list
            .holes_of(channel)
            .filter(|hole| hole.why.is_recorders());
        holes
            .map(|hole| hole.frame..hole.frame + hole.frames)
            .collect()
    };
    let mut remarks: Vec<String> = (channels.iter())
        .filter_map(|channel| not_come(&list, channel))
        .collect();
    if list.holes_left_out > 0 {
        remarks.push(format!(
            "The recorder has {} more holes than it lists: a fault may be one of them.",
            list.holes_left_out
        ));
    }
    Ok(Both {
        files: channels.map(|channel| folder.join(&channel.file)),
        holes: channels.map(own),
        remarks,
    })
}

/// What did not come from a channel's source: the source may have been away, or
/// the network. In the file it is silence, and compared as such.
fn not_come(list: &Recording, channel: &Channel) -> Option<String> {
    let holes: Vec<&Hole> = (list.holes_of(channel))
        .filter(|hole| !hole.why.is_recorders())
        .collect();
    let first = holes.first()?;
    let lost: u64 = holes.iter().map(|hole| hole.lost).sum();
    Some(format!(
        "`{}` did not come over the network {}, {:.3} s in all, at first at {} of the recording.",
        channel.label,
        match holes.len() {
            1 => "once".to_string(),
            times => format!("{times} times"),
        },
        lost as f64 / f64::from(list.rate),
        clock_moment(first.frame, list.rate)
    ))
}

/// Tells how far the second is behind the first, and gives it when it is known.
fn compare_channels(args: &CompareArgs) -> Result<Option<i64>, Box<dyn Error>> {
    let [first, second] = both(args)?.files;
    let comparison = compare(&first, &second, args.farthest)?;
    say(&comparison.to_string());
    Ok(match comparison.answer {
        Answer::Offset(offset) => Some(offset.frames),
        Answer::Unknown(_) => None,
    })
}

fn differ(args: &DifferenceArgs) -> Result<ExitCode, Box<dyn Error>> {
    let later = match args.later {
        Some(frames) => Some(frames),
        None => compare_channels(&args.both)?,
    };
    let Some(later) = later else {
        return Ok(ExitCode::FAILURE);
    };
    let Both {
        files: [first, second],
        holes: [of_first, of_second],
        remarks,
    } = both(&args.both)?;
    let difference = difference(&first, &second, later, [&of_first, &of_second])?;
    say(&difference.to_string());
    remarks.iter().for_each(|remark| say(remark));
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use sx_dante::NetworkTime;
    use sx_dante::device::{Blocks, Clock, Receiving};

    use super::*;

    fn status(receiving: [bool; 2]) -> Status {
        let channel = |label: &str, receiving, subscription| Receiving {
            label: label.to_string(),
            source: None,
            receiving,
            subscription,
            frames: 0,
            lost: 0,
            late: 0,
        };
        Status {
            name: "recorder-a".to_string(),
            rate: 1000,
            state: State::Running,
            starts: 1,
            error: None,
            other_ports: false,
            clock: Some(Clock {
                ready: true,
                source: "service".to_string(),
                holdover: false,
                re_anchors: 0,
            }),
            receive: vec![
                channel("Speech 1", receiving[0], Some("Unresolved")),
                channel("Mix L", receiving[1], None),
            ],
            transmit: vec![],
            blocks: Blocks::default(),
            network: None::<NetworkTime>,
        }
    }

    #[test]
    fn a_line_tells_what_is_wrong() {
        let progress = Progress {
            frames: 3_723_456,
            lost: vec![5, 77],
            free_bytes: Some(98_765_432_100),
        };
        let told = |status: &Status| line(status, &progress);
        let end = "come in, most lost by one 77 frames, 98 GB free";
        assert_eq!(
            told(&status([true, true])),
            format!("1:02:03: 2 of 2 channels {end}")
        );
        assert_eq!(
            told(&status([false, false])),
            format!(
                "1:02:03: 0 of 2 channels {end}; nothing from `Speech 1` (Unresolved), \
                 `Mix L` (not subscribed)"
            )
        );
        let mut without = status([true, true]);
        without.clock = without.clock.map(|clock| Clock {
            ready: false,
            ..clock
        });
        assert!(told(&without).starts_with("1:02:03, no clock on the network yet: 2 of"));
        without.clock = None;
        without.state = State::Waiting;
        assert!(told(&without).starts_with("1:02:03, waiting for the network interface: "));
        without.state = State::Retrying;
        without.error = Some("no port".to_string());
        let line = told(&without);
        assert!(line.starts_with("1:02:03, the device did not start and is tried again: "));
        assert!(line.ends_with(" free; last error: no port"), "{line}");
        without.error = None;
        without.blocks.failed = Some("broken".to_string());
        assert!(told(&without).ends_with("; last error: broken"));
    }

    #[test]
    fn a_line_of_the_player_tells_how_far_it_is_and_who_hears_nothing() {
        let mut status = status([true, true]);
        let rate = u64::from(status.rate);
        let played = Played {
            frames: 65 * rate,
            of: 186 * rate,
            late: 7,
        };
        let told = |status: &Status| played_line(status, played);
        let far = "0:01:05 of 0:03:06";
        let end = "0 blocks missed, 7 frames read too late";
        assert_eq!(told(&status), format!("{far}, {end}"));
        status.transmit = [("A", 0), ("B", 2), ("C", 0)]
            .map(|(label, receivers)| Transmitting {
                label: label.to_string(),
                receivers,
            })
            .to_vec();
        status.blocks.lost = 3;
        status.clock = None;
        assert_eq!(
            told(&status),
            format!(
                "{far}, no clock on the network yet, 3 blocks missed, 7 frames read too late; \
                 nobody receives `A`, `C`"
            )
        );
        status.error = Some("no port".to_string());
        assert!(told(&status).ends_with("`C`; last error: no port"));
    }

    #[test]
    fn a_change_is_told_at_once() {
        let first = state(&status([true, false]));
        assert_eq!(first, (State::Running, true, vec![true, false]));
        let mut without = status([true, false]);
        without.clock = None;
        assert_eq!(state(&without), (State::Running, false, vec![true, false]));
    }

    #[test]
    fn the_end_is_told_with_its_reason_and_the_losses() {
        let mut recording = Recording {
            program: String::new(),
            device: String::new(),
            begun: String::new(),
            rate: 1000,
            frames: 65_999,
            stretches: vec![],
            channels: vec![Channel {
                label: "Speech 1".to_string(),
                source: None,
                file: "01 Speech 1.wav".to_string(),
                lost: 12,
            }],
            holes: vec![],
            holes_left_out: 0,
            ended: Some(End::Stopped),
        };
        assert_eq!(
            ended(&recording),
            "0:01:05 recorded, stopped\n  01 Speech 1.wav: 12 frames lost"
        );
        for (why, words) in [
            (Some(End::Length), "it has its length"),
            (Some(End::Full), "ENDED EARLY"),
            (Some(End::Disk), "the disk is full: it ENDED EARLY"),
            (Some(End::Failed), "it FAILED"),
            (None, "it FAILED"),
        ] {
            recording.ended = why;
            assert!(ended(&recording).contains(words), "{why:?}");
        }
    }

    #[test]
    fn the_end_is_the_next_time_of_day() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 1, 31, 20, 15, 30).unwrap();
        let at = |text| next(&now, time_of_day(text).unwrap()).unwrap().to_rfc3339();
        assert_eq!(at("21:30"), "2026-01-31T21:30:00+01:00");
        assert_eq!(at("20:15"), "2026-02-01T20:15:00+01:00");
        assert_eq!(at("00:00"), "2026-02-01T00:00:00+01:00");
        // Just now is a day away.
        let now = zone.with_ymd_and_hms(2026, 1, 31, 20, 15, 0).unwrap();
        let end = next(&now, time_of_day("20:15").unwrap()).unwrap();
        assert_eq!(end.to_rfc3339(), "2026-02-01T20:15:00+01:00");
        assert!(time_of_day("24:00").is_err());
    }

    #[test]
    fn a_length_and_an_end_do_not_go_together() {
        let parsed = |more: &[&str]| {
            let words = ["sx-record", "record", "--site", "a", "--out", "b"];
            Cli::try_parse_from(words.iter().chain(more)).map(|_| ())
        };
        parsed(&["--for", "1h 30m"]).unwrap();
        parsed(&["--until", "21:30"]).unwrap();
        parsed(&["--for", "90s", "--until", "21:30"]).unwrap_err();
        parsed(&["--for", "long"]).unwrap_err();
    }
}
