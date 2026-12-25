use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::Duration;

use super::*;

const SOON: Duration = Duration::from_millis(500);

/// `None` without administrator rights.
fn refuse(net: Net, protocol: u8, people_only: bool) -> Option<Filters> {
    let what = Refuse {
        to: &[net, ("192.0.2.7".parse().unwrap(), 32)],
        protocols: &[protocol],
        ports: &[853, 443],
        people_only,
    };
    match Filters::new(&what) {
        Ok(filters) => Some(filters),
        // FWP_E_... and access denied alike: say why.
        Err(e) => {
            eprintln!("skipped: needs administrator rights (error {e:#x})");
            assert_eq!(e, 5, "only a lack of rights may stop it");
            None
        }
    }
}

/// Networks that include `ip`, and one that doesn't.
fn networks(ip: IpAddr) -> ([Net; 2], Net) {
    match ip {
        IpAddr::V4(_) => ([(ip, 32), (ip, 26)], ("127.0.0.128".parse().unwrap(), 26)),
        IpAddr::V6(_) => ([(ip, 128), (ip, 64)], ("2001:db8::".parse().unwrap(), 32)),
    }
}

#[test]
fn open_udp_connections_are_refused_until_the_filters_go() {
    for ip in ["127.0.0.77", "::1"] {
        let ip: IpAddr = ip.parse().unwrap();
        let Ok(server) = UdpSocket::bind((ip, 443)) else {
            eprintln!("skipped: cannot use port 443 of {ip}");
            continue;
        };
        server.set_read_timeout(Some(SOON)).unwrap();
        let client = UdpSocket::bind((ip, 0)).unwrap();
        client.connect((ip, 443)).unwrap();
        let arrives = || {
            let _ = client.send(b"ping");
            server.recv(&mut [0; 16]).is_ok()
        };
        assert!(arrives(), "{ip}");
        let (inside, outside) = networks(ip);
        let Some(other) = refuse(outside, UDP, false) else {
            return;
        };
        assert!(arrives(), "{ip}: another network");
        let tcp = refuse(inside[0], TCP, false);
        assert!(arrives(), "{ip}: another protocol");
        drop((other, tcp));
        for net in inside {
            for people_only in [false, true] {
                let filters = refuse(net, UDP, people_only);
                assert!(!arrives(), "{net:?}: refused (people only: {people_only})");
                drop(filters);
                assert!(arrives(), "{net:?}: allowed again");
            }
        }
    }
}

#[test]
fn tcp_connections_are_refused_and_open_ones_end() {
    let ip: IpAddr = "127.0.0.78".parse().unwrap();
    let Ok(listener) = TcpListener::bind((ip, 443)) else {
        eprintln!("skipped: cannot use port 443 of {ip}");
        return;
    };
    let mut client = TcpStream::connect((ip, 443)).unwrap();
    let (mut server, _) = listener.accept().unwrap();
    server.set_read_timeout(Some(SOON)).unwrap();
    client.write_all(b"ping").unwrap();
    assert!(server.read_exact(&mut [0; 4]).is_ok());

    let Some(filters) = refuse((ip, 32), TCP, true) else {
        return;
    };
    let _ = client.write_all(b"pong");
    assert!(server.read_exact(&mut [0; 4]).is_err(), "open connection");
    assert!(TcpStream::connect((ip, 443)).is_err(), "new connection");
    drop(filters);
    assert!(TcpStream::connect((ip, 443)).is_ok(), "allowed again");
}

#[test]
fn networks_are_read() {
    let net = |ip: &str, bits| Some((ip.parse().unwrap(), bits));
    assert_eq!(parse_net("192.0.2.7"), net("192.0.2.7", 32));
    assert_eq!(parse_net("192.0.2.0/24"), net("192.0.2.0", 24));
    assert_eq!(parse_net("2001:db8::1"), net("2001:db8::1", 128));
    assert_eq!(parse_net("2001:db8::/32"), net("2001:db8::", 32));
    for bad in ["", "x", "192.0.2.0/33", "192.0.2.0/", "2001:db8::/129"] {
        assert_eq!(parse_net(bad), None, "{bad}");
    }
}
