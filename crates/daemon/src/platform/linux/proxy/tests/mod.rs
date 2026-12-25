use super::*;
use crate::webfilter::{AllowlistRule, HttpGate};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::thread::{JoinHandle, spawn};

use super::reactor::{Timeouts, run_single};

mod names;
mod owner_lookup;
mod reactor;
mod refusals;
mod relay;
mod slots;

pub(super) const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// A filter for 4 connections that blocks reddit.com.
pub(super) fn shared() -> Arc<Shared> {
    filter(4, rules(&["reddit.com"]), &[])
}

/// A filter for `max` connections with these rules and what they belong to.
pub(super) fn filter(max: usize, rules: WebRules, meta: &[(&str, &BlockMeta)]) -> Arc<Shared> {
    let shared = Shared::new(vec![], max);
    let meta = meta
        .iter()
        .map(|&(site, meta)| (site.into(), meta.clone()))
        .collect();
    *shared.blocked.write().unwrap() = Arc::new(BlockedState { rules, meta });
    Arc::new(shared)
}

pub(super) fn rules(blocked: &[&str]) -> WebRules {
    let blocked = blocked.iter().map(|d| d.to_string()).collect();
    WebRules {
        blocked,
        allowlists: vec![],
    }
}

pub(super) fn allowlist(id: &str, domains: &[&str], meta: &BlockMeta) -> AllowlistRule {
    let domains = domains.iter().map(|d| d.to_string()).collect();
    AllowlistRule {
        id: id.into(),
        domains,
        meta: meta.clone(),
    }
}

pub(super) fn get(host: &str) -> Vec<u8> {
    format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").into()
}

/// What a browser that sends `data` receives until the filter hangs up.
pub(super) fn answer(shared: &Arc<Shared>, kind: Kind, data: &[u8]) -> String {
    let (browser, client) = pair();
    let done = handle(client, kind, SocketAddr::new(LOCAL, 443), shared);
    (&browser).write_all(data).unwrap();
    let answer = drain(&browser);
    done.join().unwrap();
    String::from_utf8(answer).unwrap()
}

/// Check that `data` reaches the server as it is, in pieces of `size` bytes.
/// Returns the sockets of the browser and the server.
pub(super) fn passes(
    shared: &Arc<Shared>,
    kind: Kind,
    data: &[u8],
    size: usize,
) -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (browser, client) = pair();
    handle(client, kind, listener.local_addr().unwrap(), shared);
    for piece in data.chunks(size) {
        (&browser).write_all(piece).unwrap();
    }
    let (server, _) = listener.accept().unwrap();
    receive(&server, data);
    (browser, server)
}

pub(super) fn send(from: &TcpStream, to: &TcpStream, data: &[u8]) {
    (&*from).write_all(data).unwrap();
    receive(to, data);
}

/// Check that `data` is what arrives next.
pub(super) fn receive(mut stream: &TcpStream, data: &[u8]) {
    let mut got = vec![0; data.len()];
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.read_exact(&mut got).unwrap();
    assert_eq!(got, data);
}
/// A connected pair of sockets.
pub(super) fn pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    (a, l.accept().unwrap().0)
}

/// Everything `s` receives until the other side closes or goes quiet.
pub(super) fn drain(s: &TcpStream) -> Vec<u8> {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut all = vec![];
    let _ = (&*s).read_to_end(&mut all);
    all
}

/// Relay a plain-HTTP connection whose first request (`first`) went
/// through; returns the browser's socket and the server's.
pub(super) fn http_relay(first: &[u8], shared: &Arc<Shared>) -> (TcpStream, TcpStream) {
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let mut gate = HttpGate::default();
    let mut out = vec![];
    gate.feed(first, &*shared.blocked(), &mut out).unwrap();
    (&upstream).write_all(&out).unwrap();
    let hosts = gate.first_hosts().to_vec();
    // example.org's requests may go to 127.0.0.1 here.
    shared.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    relay(client, upstream, Some(gate), hosts, shared);
    (browser, server)
}

/// Handle a connection on a thread of its own until it is closed.
pub(super) fn handle(
    client: TcpStream,
    kind: Kind,
    dst: SocketAddr,
    shared: &Arc<Shared>,
) -> JoinHandle<()> {
    let shared = shared.clone();
    spawn(move || {
        run_single(&shared, Timeouts::default(), |r, cx| {
            r.handle(client, kind, dst, cx)
        })
    })
}

/// Relay between two sockets on a thread of its own until they are closed.
pub(super) fn relay(
    client: TcpStream,
    upstream: TcpStream,
    gate: Option<HttpGate>,
    hosts: Vec<String>,
    shared: &Arc<Shared>,
) -> JoinHandle<()> {
    let shared = shared.clone();
    spawn(move || {
        run_single(&shared, Timeouts::default(), |r, cx| {
            r.relay(client, upstream, gate, hosts, cx)
        })
    })
}

/// A relay of `host`: the browser's and the server's socket.
pub(super) fn relayed(host: &str, shared: &Arc<Shared>) -> (TcpStream, TcpStream, JoinHandle<()>) {
    let ((browser, client), (upstream, server)) = (pair(), pair());
    let done = relay(client, upstream, None, vec![host.into()], shared);
    (browser, server, done)
}

impl Proxy {
    pub(super) fn update(shared: &Arc<Shared>, rules: WebRules) {
        let ports = FilterPorts {
            v4: (0, 0),
            v6: None,
        };
        Proxy {
            shared: shared.clone(),
            ports,
        }
        .set_blocked(rules, HashMap::new());
    }
}
