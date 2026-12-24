//! The log of a program: a file for every day in a folder, or the console. An
//! installed program has no console, so what it says has to go to a file.

use std::io;
use std::path::Path;

use tracing_appender::rolling::{InitError, RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::BoxMakeWriter;

/// So many days are kept.
const DAYS: usize = 30;

/// Begins the log of the program `name`: in `folder`, or on the console. How
/// much is told is said by `RUST_LOG`. A panic is told too.
///
/// # Errors
///
/// Fails when no file can be written in the folder.
pub fn start(name: &str, folder: Option<&Path>) -> Result<(), InitError> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let writer = match folder {
        Some(folder) => BoxMakeWriter::new(file(name, folder)?),
        None => BoxMakeWriter::new(io::stderr),
    };
    let log = tracing_subscriber::fmt().with_env_filter(filter);
    log.with_ansi(folder.is_none()).with_writer(writer).init();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!("{panic}");
        before(panic);
    }));
    Ok(())
}

fn file(name: &str, folder: &Path) -> Result<RollingFileAppender, InitError> {
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(name)
        .filename_suffix("log")
        .max_log_files(DAYS)
        .build(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_day_has_its_own_file_and_old_ones_go() {
        let folder = tempfile::tempdir().unwrap();
        for day in 1..=DAYS + 5 {
            let old = format!("engine.2020-{:02}-{:02}.log", day / 28 + 1, day % 28 + 1);
            std::fs::write(folder.path().join(old), "old").unwrap();
        }
        let mut log = file("engine", folder.path()).unwrap();
        log.write_all(b"now\n").unwrap();
        let files: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .collect();
        assert_eq!(files.iter().filter(|text| *text == "now\n").count(), 1);
        assert_eq!(files.len(), DAYS);
    }
}
