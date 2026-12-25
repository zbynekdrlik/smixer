//! `smixer-engine` as it is started on the computer.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

use sx_proto::{Command as Ask, Fader};

use crate::client::Client;
use crate::{hold, unique, until, write_site};

fn start(site: &Path, data: &Path, port: u16) -> Child {
    Command::new(env!("CARGO_BIN_EXE_smixer-engine"))
        .arg("--site")
        .arg(site)
        .arg("--data")
        .arg(data)
        .args(["--port", &port.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn log(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_site_that_cannot_be_ends_the_program_with_the_reason() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let site = folder.path().join("site.toml");
    std::fs::write(&site, "[dante]\n").unwrap();
    let output = start(&site, folder.path(), 0).wait_with_output().unwrap();
    assert!(!output.status.success());
    let log = log(&output);
    assert!(log.contains("there is no [mixer] section"), "{log}");
}

/// Sets a fader and ends the program at once by `end`; everything else is kept.
fn kept_when_it_ends_by(end: impl FnOnce(&Child, &mut Client)) {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let site = write_site(folder.path(), &unique("program"), "nobody", "");
    let data = folder.path().join("data");
    let port = free_port();
    let engine = start(&site, &data, port);
    let address = (Ipv4Addr::LOCALHOST, port).into();
    until("it listens", || TcpStream::connect(address).is_ok());
    let mut client = Client::listening(address);
    client.status(|status| status.dante.is_some());
    client
        .ask(Ask::Fader {
            of: Fader::Strip("voice".into()),
            db: -3.5,
        })
        .unwrap();
    end(&engine, &mut client);
    let output = engine.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", log(&output));
    let kept = std::fs::read_to_string(data.join("state.json")).unwrap();
    assert!(kept.contains("\"fader_db\": -3.5"), "{kept}");
}

#[test]
fn what_was_set_a_moment_before_somebody_ends_it_is_kept() {
    kept_when_it_ends_by(|_, client| client.ask(Ask::End).unwrap());
}

#[cfg(unix)]
#[test]
fn what_was_set_a_moment_before_a_signal_is_kept() {
    kept_when_it_ends_by(|engine, _| {
        let killed = Command::new("kill").arg(engine.id().to_string()).status();
        assert!(killed.unwrap().success());
    });
}
