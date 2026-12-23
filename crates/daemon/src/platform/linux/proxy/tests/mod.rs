use super::*;

#[cfg(test)]
mod bench;
mod names;
mod owner_lookup;
mod reactor;
mod refusals;
mod relay;
mod slots;

pub(super) const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

pub(super) fn shared() -> Arc<Shared> {
    let shared = Shared::new(vec![], 4);
    *shared.blocked.write().unwrap() = Arc::new(BlockedState {
        rules: WebRules {
            blocked: ["reddit.com".to_string()].into(),
            allowlists: vec![],
        },
        meta: HashMap::new(),
    });
    Arc::new(shared)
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
pub(super) fn http_relay(first: &str) -> (TcpStream, TcpStream, Arc<Shared>) {
    let shared = shared();
    let (browser, client) = pair();
    let (upstream, server) = pair();
    let mut gate = HttpGate::default();
    let mut out = vec![];
    gate.feed(first.as_bytes(), &*shared.blocked(), &mut out)
        .unwrap();
    (&upstream).write_all(&out).unwrap();
    let s = shared.clone();
    let hosts = gate.first_hosts().to_vec();
    // example.org's requests may go to 127.0.0.1 here.
    s.names.has_with("example.org", LOCAL, |_| vec![LOCAL]);
    std::thread::spawn(move || super::relay(client, upstream, Some(gate), LOCAL, hosts, &s));
    (browser, server, shared)
}
