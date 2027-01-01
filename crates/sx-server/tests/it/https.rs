//! The page under its public name.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use wstack_https::{Certificate, Store};

use crate::engine::Engine;
use crate::http::get;
use crate::{Server, free_port::free_port, keep, until};

const NAME: &str = "page.example.org";

fn section(port: u16) -> String {
    format!("[server.https]\nname = \"{NAME}\"\nport = {port}")
}

/// Asks for the page's status as a browser does that trusts only `root`. ring
/// has nothing against the quantum computers of the future, and is what
/// `wstack-https` has too.
#[allow(deprecated)]
fn ask(port: u16, root: &CertificateDer<'static>) -> std::io::Result<String> {
    let mut roots = RootCertStore::empty();
    roots.add(root.clone()).unwrap();
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    let client = ClientConnection::new(Arc::new(config), NAME.try_into().unwrap()).unwrap();
    let mut stream = StreamOwned::new(client, TcpStream::connect((Ipv4Addr::LOCALHOST, port))?);
    stream.sock.set_read_timeout(Some(crate::BOUND))?;
    let asked = format!("GET /api/status HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n");
    stream.write_all(asked.as_bytes())?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

#[test]
fn the_page_is_there_under_its_name_with_its_certificate() {
    let engine_port = free_port();
    let _engine = Engine::start(engine_port);
    let port = free_port();
    let made = rcgen::generate_simple_self_signed([NAME.to_owned()]).unwrap();
    let pem = made.cert.pem() + &made.signing_key.serialize_pem();
    let mut server = Server::start(engine_port, &section(port));
    let store = Store::new(&server.data().join("https"));
    let certificate = Certificate::read(pem, NAME).unwrap();
    store.keep_certificate(&certificate).unwrap();
    server.again();
    let answer = until("the page is there over HTTPS", || {
        ask(port, made.cert.der()).ok()
    });
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("\"app\":\"smixer\""), "{answer}");
    // The port without it stays as it was, and nothing is wrong.
    let status = get(server.address, "/api/status").json();
    let told = status["status"]["problems"].to_string() + &status["problems"].to_string();
    assert!(!told.contains(NAME), "{status}");
}

#[test]
fn a_page_without_its_certificate_says_what_to_do() {
    let engine_port = free_port();
    let _engine = Engine::start(engine_port);
    let server = Server::start(engine_port, &section(free_port()));
    let status = until("it is told", || {
        let status = get(server.address, "/api/status").body;
        status.contains(NAME).then_some(status)
    });
    assert!(
        status.contains("`smixer-server token` takes it"),
        "{status}"
    );
    // What can be no token is not kept in the place of one that is.
    assert!(keep("token", &server.data(), "a-token-of-an-example-page"));
    let kept = std::fs::read(server.data().join("https/cloudflare-token.sealed")).unwrap();
    assert!(!keep("token", &server.data(), "no token"));
    let now = std::fs::read(server.data().join("https/cloudflare-token.sealed")).unwrap();
    assert_eq!(kept, now);
}
