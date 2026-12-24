use std::net::UdpSocket;
use std::time::Duration;

use super::*;

/// Whether what `client` sends reaches `server`.
fn arrives(client: &UdpSocket, server: &UdpSocket) -> bool {
    let _ = client.send(b"ping");
    server.recv(&mut [0; 16]).is_ok()
}

#[test]
fn open_connections_are_refused_until_the_filters_go() {
    for ip in ["127.0.0.77", "::1"] {
        let ip: IpAddr = ip.parse().unwrap();
        let Ok(server) = UdpSocket::bind((ip, 443)) else {
            eprintln!("skipped: cannot use port 443 of {ip}");
            continue;
        };
        server
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let client = UdpSocket::bind((ip, 0)).unwrap();
        client.connect((ip, 443)).unwrap();
        assert!(arrives(&client, &server), "{ip}");

        let other = Filters::new(&["192.0.2.7".parse().unwrap(), "2001:db8::7".parse().unwrap()]);
        if let Err(e) = other {
            eprintln!("skipped: needs administrator rights (error {e:#x})");
            return;
        }
        assert!(arrives(&client, &server), "{ip}: other addresses");

        let filters = Filters::new(&[ip]);
        assert!(filters.is_ok());
        assert!(!arrives(&client, &server), "{ip}: refused");
        drop(filters);
        assert!(arrives(&client, &server), "{ip}: allowed again");
    }
}
