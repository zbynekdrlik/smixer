//! Channels that the site file renames, on a device whose state is kept in a
//! file because a controller has changed something.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16};

use dlink::slots;
use dstack::arc::{client::Udp, control};
use dstack::ctl::Requests;
use sx_dante::{Block, Device, Process, Section, start};

use crate::{BOUND, hold, sender, site, unique, until};

struct Nothing;

impl Process for Nothing {
    fn process(&mut self, _: &mut Block<'_>) {}
}

/// A device that receives these labels from these sources.
fn receiver(folder: &Path, name: &str, receive: &[(&str, &str)]) -> Device {
    let mut text = site(name, "", &[], &[]);
    for (label, source) in receive {
        text += &format!("[[dante.receive]]\nlabel = \"{label}\"\nsource = \"{source}\"\n");
    }
    let device = start(&Section::parse(&text, folder).unwrap(), Nothing).unwrap();
    until("sound comes on every channel", || {
        let status = device.status();
        status.receive.len() == receive.len() && status.receive.iter().all(|it| it.receiving)
    });
    device
}

/// The control port the next device started here will take, and take again
/// when it comes back.
fn next_port() -> u16 {
    let free = slots::first_free(|ports| slots::binds(Ipv4Addr::LOCALHOST, ports));
    free.unwrap().0.arc
}

/// Does something to the device at `port` as Dante Controller does.
fn control(port: u16, what: impl FnOnce(&mut Udp<'_>)) {
    let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let (seq, requests, stop) = (
        AtomicU16::new(1),
        Requests::default(),
        AtomicBool::new(false),
    );
    what(&mut Udp::open(Ipv4Addr::LOCALHOST, to, &seq, BOUND, &requests, &stop).unwrap());
}

/// The receiving channels as the network knows them: name, and source.
fn known(port: u16) -> Vec<(String, String)> {
    let mut known = Vec::new();
    control(port, |arc| {
        known.extend(control::rx_channels(arc).unwrap().into_iter().map(|it| {
            let source = [it.tx_channel.unwrap(), it.tx_device.unwrap()].join("@");
            (it.label, source)
        }));
    });
    known
}

fn are(known: &[(String, String)], channels: &[(&str, &str)]) {
    let known = known.iter().map(|(label, source)| (&**label, &**source));
    assert_eq!(known.collect::<Vec<_>>(), channels);
}

#[test]
fn a_channel_that_the_site_file_renames_has_its_new_name_and_keeps_its_source() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (from, name) = (unique("names-from"), unique("names"));
    let _sender = sender(folder.path(), &from, "");
    let (a, b) = (format!("A@{from}"), format!("B@{from}"));
    let port = next_port();
    let device = receiver(
        folder.path(),
        &name,
        &[("One", &a), ("Two", &a), ("Three", &a)],
    );
    control(port, |arc| control::subscribe(arc, 2, "B", &from).unwrap());
    until("the controller's change is there", || known(port)[1].1 == b);
    are(&known(port), &[("One", &a), ("Two", &b), ("Three", &a)]);
    device.stop().unwrap();
    // `Two` is the third channel's name now.
    let device = receiver(
        folder.path(),
        &name,
        &[("One", &a), ("Zwei", &a), ("Two", &a)],
    );
    are(&known(port), &[("One", &a), ("Zwei", &b), ("Two", &a)]);
    device.stop().unwrap();
}

#[test]
fn a_channel_that_the_site_file_leaves_out_takes_only_its_own_source_along() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (from, name) = (unique("names-from"), unique("names"));
    let _sender = sender(folder.path(), &from, "");
    let (a, b) = (format!("A@{from}"), format!("B@{from}"));
    let port = next_port();
    let all = [("One", &*a), ("Gone", &*a), ("Three", &*a), ("Four", &*a)];
    let device = receiver(folder.path(), &name, &all);
    control(port, |arc| control::subscribe(arc, 3, "B", &from).unwrap());
    until("the controller's change is there", || known(port)[2].1 == b);
    device.stop().unwrap();
    let left = [("One", &*a), ("Three", &*a), ("Four", &*a)];
    let device = receiver(folder.path(), &name, &left);
    are(&known(port), &[("One", &a), ("Three", &b), ("Four", &a)]);
    device.stop().unwrap();
}
