//! The time the network takes ([`sx_dante::NetworkTime`]), measured: by what
//! arrives in raw packets, and by when a block is handed over.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dlink::slots;
use dstack::flows::client::Client;
use dstack::flows::control::FlowRequest;
use dstack::info::{AppLosses, client};
use dstack::media::packet;
use sx_dante::{Block, Lost, Process, Section, start};

use crate::{BOUND, RATE, WRAP, decode, hold, sender, site, unique, until};

/// Copies its inputs to its outputs, and notes how long after a block's start
/// it gets the block, in frames.
struct Through {
    handed: Arc<Mutex<Vec<i64>>>,
    /// A moment and the computer's time at it. The media clock of a test run
    /// is that time when the device starts and runs on by itself from there,
    /// while the computer's is corrected all the time.
    since: (Instant, Duration),
}

impl Process for Through {
    fn process(&mut self, block: &mut Block<'_>) {
        let now = self.since.1 + self.since.0.elapsed();
        let now = now.as_nanos() * u128::from(RATE) / 1_000_000_000;
        if let Some(start) = block.start()
            && let Ok(mut handed) = self.handed.try_lock()
        {
            handed.push(now as i64 - start as i64);
        }
        let mut sound = [0.0; 1024];
        for channel in 0..block.outputs() {
            let sound = &mut sound[..block.frames()];
            sound.copy_from_slice(block.input(channel));
            block.output(channel).copy_from_slice(sound);
        }
    }
}

/// Takes a raw flow of the transmit channels 1 and 2 from the device whose flow
/// port is `port`, and returns per channel how much later its samples are
/// stamped than they say. That must be the same for all of them.
fn stamp_less_code(port: u16) -> [u64; 2] {
    let ip = Ipv4Addr::LOCALHOST;
    let socket = UdpSocket::bind((ip, 0)).unwrap();
    let wait = Some(Duration::from_millis(200));
    socket.set_read_timeout(wait).unwrap();
    let SocketAddr::V4(at) = socket.local_addr().unwrap() else {
        panic!("not IPv4")
    };
    let request = FlowRequest {
        rx_host: unique("witness"),
        rx_flow_name: "witness".to_string(),
        sample_rate: RATE as u32,
        bits: 24,
        channels: vec![Some(1), Some(2)],
        fpp: 16,
        rx: at,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut asked: Option<Instant> = None;
    let mut found = [const { Vec::new() }; 2];
    until("a second of sound in packets", || {
        // A flow nobody keeps alive ends after four seconds.
        if asked.is_none_or(|asked| asked.elapsed() > Duration::from_secs(3)) {
            asked = Some(Instant::now());
            runtime
                .block_on(Client::new(ip).request_flow(SocketAddrV4::new(ip, port), &request))
                .unwrap();
        }
        let mut buffer = [0u8; 2048];
        while let Ok(n) = socket.recv(&mut buffer) {
            let (seconds, sub) = packet::read_header(&buffer[..n]).unwrap();
            let stamp = u64::from(seconds) * RATE + u64::from(sub);
            packet::read_frames(&buffer[..n], 2, 3, |frame, channel, word| {
                if let Some(said) = decode(word >> 8) {
                    let stamp = (stamp + frame as u64) % WRAP;
                    found[channel].push((stamp + WRAP - said) % WRAP);
                }
            })
            .unwrap();
            if found.iter().all(|found| found.len() as u64 >= RATE) {
                return true;
            }
        }
        false
    });
    found.map(|found| {
        assert!(
            found.iter().all(|x| *x == found[0]),
            "it changes on the way"
        );
        found[0]
    })
}

/// The ports the next device started here will take.
fn next_flow_port() -> u16 {
    let free = slots::first_free(|ports| slots::binds(Ipv4Addr::LOCALHOST, ports));
    free.unwrap().0.flows
}

#[test]
fn a_senders_output_is_stamped_when_the_network_time_says() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let port = next_flow_port();
    // Its channels say the stamp the network time foretells.
    let device = sender(folder.path(), &unique("source"), "");
    assert_eq!(stamp_less_code(port), [0, 0]);
    println!("a device that only sends: {:?}", device.network().unwrap());
    device.stop().unwrap();
}

#[test]
fn the_network_time_is_what_the_sound_takes_from_stamp_to_stamp() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (near, far) = (unique("near"), unique("far"));
    let near_device = sender(folder.path(), &near, "");
    let far_device = sender(folder.path(), &far, "receive_buffer_ns = 40_000_000");
    // The mixer's own latency is above the near source's and below the far
    // one's.
    let latency = "receive_buffer_ns = 24_000_000\nwork_margin_ns = 40_000_000";
    let port = next_flow_port();
    let handed = Arc::new(Mutex::new(Vec::with_capacity(1 << 20)));
    let text = site(
        &unique("mixer"),
        latency,
        &[format!("A@{near}"), format!("B@{far}")],
        &["Thru 1", "Thru 2"],
    );
    let through = Through {
        handed: Arc::clone(&handed),
        since: (
            Instant::now(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap(),
        ),
    };
    let mixer = start(&Section::parse(&text, folder.path()).unwrap(), through).unwrap();
    until("both sources come in", || {
        mixer
            .status()
            .receive
            .iter()
            .all(|channel| channel.receiving)
    });
    handed.lock().unwrap().clear();
    let measured = stamp_less_code(port);
    let network = mixer.network().unwrap();
    let mut handed = handed.lock().unwrap().clone();
    handed.sort_unstable();
    let (first, median) = (handed[0], handed[handed.len() / 2]);
    println!("{network:?}, measured {measured:?}, handed over after {first} ({median}) frames");
    assert_eq!(network.later[0], 0);
    assert!(network.later[1] > 0, "the far source is read later");
    let whole: Vec<u64> = network.received().map(|r| r + network.send).collect();
    assert_eq!(measured, whole[..]);
    // A block is due `receive` after its start; the thread wakes a little
    // later. The two looks at the computer's time are not quite at one moment.
    let late = first - network.receive as i64;
    assert!((-10..100).contains(&late), "{late} frames after it was due");

    let status = mixer.status();
    let receivers: Vec<usize> = status.transmit.iter().map(|c| c.receivers).collect();
    assert_eq!(receivers, [1, 1], "the witness");
    for device in [mixer, near_device, far_device] {
        device.stop().unwrap();
    }
}

#[test]
fn what_the_program_lost_can_be_asked_for_on_the_network() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let device = sender(folder.path(), &unique("lost"), "");
    let socket = client::unicast_socket(Ipv4Addr::LOCALHOST).unwrap();
    let app = || {
        let figures = client::loss_figures(&socket, Ipv4Addr::LOCALHOST, None, BOUND);
        figures.unwrap().app
    };
    assert_eq!(app(), None, "it has not said anything yet");
    device.tell_lost(Lost {
        begins: 1,
        missed: 2,
        late: 3,
    });
    let told = AppLosses {
        missed: 2,
        late: 3,
        startup_missed: 1,
    };
    assert_eq!(app(), Some(told));
    device.stop().unwrap();
}
