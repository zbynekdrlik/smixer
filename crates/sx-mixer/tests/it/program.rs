//! `smixer-engine` as it is started on the computer.

use std::net::{Ipv4Addr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

#[cfg(windows)]
use sx_proto::{ChainState, InsertId, Place};
use sx_proto::{Command as Ask, Fader};

use crate::client::Client;
use crate::free_port::free_port;
use crate::{hold, unique, until, write_site};

pub fn start(site: &Path, data: &Path, port: u16) -> Child {
    Command::new(env!("CARGO_BIN_EXE_smixer-engine"))
        .arg("--site")
        .arg(site)
        .arg("--data")
        .arg(data)
        .args(["--port", &port.to_string()])
        .env(astack_testplug::WINDOW, "1")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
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

/// Somebody who listens to the program as soon as it can be heard.
pub fn listening(port: u16) -> Client {
    let address = (Ipv4Addr::LOCALHOST, port).into();
    until("it listens", || TcpStream::connect(address).is_ok());
    Client::listening(address)
}

/// Sets a fader and ends the program at once by `end`; everything else is kept.
fn kept_when_it_ends_by(end: impl FnOnce(&Child, &mut Client)) {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let site = write_site(folder.path(), &unique("program"), "nobody", "");
    let data = folder.path().join("data");
    let port = free_port();
    let engine = start(&site, &data, port);
    let mut client = listening(port);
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

#[cfg(windows)]
#[test]
fn a_plug_ins_window_is_open_as_long_as_who_asked_for_it_is_there() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    astack_testplug::install(folder.path()).unwrap();
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"";
    let site = write_site(folder.path(), &unique("window"), "nobody", insert);
    let port = free_port();
    let engine = start(&site, &folder.path().join("data"), port);
    let mut stays = listening(port);
    let runs = |c: &sx_proto::ChainStatus| (c.state, &c.window) == (ChainState::Running, &None);
    stays.status(|status| status.chains.first().is_some_and(runs));
    let mut goes = listening(port);
    let insert = InsertId {
        at: Place::Strip("voice".into()),
        nth: 0,
    };
    goes.ask(Ask::Window {
        insert,
        plugin: 0,
        open: true,
        looks: false,
    })
    .unwrap();
    stays.status(|status| status.chains[0].window.is_some());
    drop(goes);
    stays.status(|status| status.chains[0].window.is_none());
    stays.ask(Ask::End).unwrap();
    assert!(engine.wait_with_output().unwrap().status.success());
}
