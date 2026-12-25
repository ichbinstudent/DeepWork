use super::super::*;
use owner::{Answer, Ends, Resolver, listed_as, owner_in, parse_reply, request};
use std::cell::{Cell, RefCell};

const V4: [&str; 2] = ["10.0.0.5:52024", "192.168.0.1:443"];
const MAPPED: [&str; 2] = ["[::ffff:10.0.0.5]:52024", "[::ffff:192.168.0.1]:443"];
const V6: [&str; 2] = ["[::1]:52024", "[2001:db8::1]:443"];

fn ends([local, remote]: [&str; 2]) -> Ends {
    (local.parse().unwrap(), remote.parse().unwrap())
}

#[test]
fn sockets_are_looked_up_in_the_likely_order() {
    let ways = |ends: Ends| listed_as(ends.0, ends.1);
    assert_eq!(ways(ends(V6)), [ends(V6)]);
    assert_eq!(ways(ends(V4)), [ends(V4), ends(MAPPED)]);
    assert_eq!(ways(ends(MAPPED)), [ends(MAPPED), ends(V4)]);
    assert!(ways(ends([V4[0], V6[1]])).is_empty());
}

#[test]
fn finds_whose_a_connection_is() {
    // A real connection, over IPv4 and IPv6, and again with the same socket.
    let me = unsafe { libc::getuid() };
    for at in ["127.0.0.1:0", "[::1]:0", "127.0.0.1:0"] {
        let Ok(l) = TcpListener::bind(at) else {
            continue;
        };
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (local, remote) = (c.local_addr().unwrap(), c.peer_addr().unwrap());
        assert_eq!(owner::owner(local, remote), Some(me), "{at}");
        drop(l);
        let nowhere = "127.0.0.1:1".parse().unwrap();
        assert_eq!(owner::owner(nowhere, nowhere), None);
    }
}

#[test]
#[cfg(target_endian = "little")]
fn finds_whose_a_connection_is_in_proc_tables() {
    let tcp6 = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:CB38 B80D0120000000000000000001000000:01BB 01 00000000:00000000 00:00000000 00000000  1002        0 10 1
   1: 0000000000000000FFFF00000500000A:CB38 0000000000000000FFFF00000100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1003        0 11 1
";
    let mut tcp = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0277 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1
   1: 0500000A:CB38 0100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1004        0 12 1
"
    .to_string();
    assert_eq!(owner_in(tcp6.as_bytes(), ends(V6)), Some(1002));
    assert_eq!(owner_in(tcp6.as_bytes(), ends(MAPPED)), Some(1003));
    assert_eq!(owner_in(tcp.as_bytes(), ends(V4)), Some(1004));
    assert_eq!(
        owner_in(tcp.as_bytes(), ends([V4[0], "192.168.0.2:443"])),
        None
    );

    // The rest of the table isn't read after the match.
    let row =
        "   2: 0100007F:0001 00000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 2 1\n";
    tcp.push_str(&row.repeat(200));
    let mut table = io::Cursor::new(tcp.as_bytes());
    assert_eq!(owner_in(&mut table, ends(V4)), Some(1004));
    assert!((table.position() as usize) < tcp.len());
}

#[test]
fn asks_the_kernel_for_the_exact_socket_or_for_none() {
    let words = |bytes: &[u8]| -> Vec<u32> {
        bytes
            .as_chunks()
            .0
            .iter()
            .map(|w| u32::from_ne_bytes(*w))
            .collect()
    };
    let raw = request(ends(V4), false, 42);
    assert_eq!(raw.len(), 72);
    assert_eq!(words(&raw)[0], 72);
    assert_eq!(raw[4..6], 20u16.to_ne_bytes()); // SOCK_DIAG_BY_FAMILY
    assert_eq!(raw[6..8], (libc::NLM_F_REQUEST as u16).to_ne_bytes());
    assert_eq!(words(&raw)[2..4], [42, 0]);
    assert_eq!(
        raw[16..20],
        [libc::AF_INET as u8, libc::IPPROTO_TCP as u8, 0, 0]
    );
    assert_eq!(words(&raw)[5], u32::MAX);
    // Ports and addresses in network order.
    assert_eq!(
        raw[24..28],
        [52024u16.to_be_bytes(), 443u16.to_be_bytes()].concat()
    );
    assert_eq!(raw[28..44], [&[10, 0, 0, 5][..], &[0; 12]].concat());
    assert_eq!(raw[44..60], [&[192, 168, 0, 1][..], &[0; 12]].concat());
    assert_eq!(words(&raw)[15..], [0, u32::MAX, u32::MAX]);

    let probe = request(ends(V6), true, 7);
    let flags = libc::NLM_F_REQUEST | libc::NLM_F_ROOT | libc::NLM_F_MATCH;
    assert_eq!(probe[6..8], (flags as u16).to_ne_bytes());
    assert_eq!(probe[16], libc::AF_INET6 as u8);
    assert_eq!(words(&probe)[5..], [0; 13]);
}

#[test]
fn reads_the_kernels_answers() {
    let message = |kind: u16, body: &[u8]| {
        let len = 16 + body.len() as u32;
        let head = [
            &len.to_ne_bytes()[..],
            &kind.to_ne_bytes(),
            &[0; 2],
            &9u32.to_ne_bytes(),
        ];
        [&head.concat(), &[0; 4][..], body].concat()
    };
    // The kernel's `inet_diag_msg` for a socket, taken from the request for it.
    let found = |socket: Ends, uid: u32| {
        let asked = request(socket, false, 9);
        let body = [
            &asked[16..17],
            &[1, 0, 0],
            &asked[24..60],
            &[0; 24],
            &uid.to_ne_bytes(),
        ];
        message(20, &[&body.concat()[..], &[0; 4]].concat())
    };
    let garbled = Err(libc::EPROTO);
    // With and without attributes at the end.
    let mut v4 = found(ends(V4), 1000);
    assert_eq!(v4.len(), 16 + 72);
    assert_eq!(parse_reply(&v4, ends(V4), 9), Ok(Some(1000)));
    v4.extend([0; 16]);
    let len = v4.len() as u32;
    v4[..4].copy_from_slice(&len.to_ne_bytes());
    assert_eq!(parse_reply(&v4, ends(V4), 9), Ok(Some(1000)));
    assert_eq!(
        parse_reply(&found(ends(V6), 1002), ends(V6), 9),
        Ok(Some(1002))
    );

    // Another socket's owner doesn't count.
    for other in [
        ["10.0.0.5:52025", V4[1]],
        [V4[0], "192.168.0.2:443"],
        MAPPED,
    ] {
        assert_eq!(
            parse_reply(&found(ends(other), 1000), ends(V4), 9),
            Ok(None)
        );
    }
    // An answer to something else, or incomplete.
    assert_eq!(parse_reply(&v4, ends(V4), 10), garbled);
    for len in [0, 12, 40] {
        assert_eq!(parse_reply(&v4[..len], ends(V4), 9), garbled);
    }
    assert_eq!(parse_reply(&message(20, &[0; 60]), ends(V4), 9), garbled);
    assert_eq!(parse_reply(&message(99, &[]), ends(V4), 9), garbled);

    let error = |errno: i32| message(libc::NLMSG_ERROR as u16, &errno.to_ne_bytes());
    assert_eq!(
        parse_reply(&error(-libc::ENOENT), ends(V4), 9),
        Err(libc::ENOENT)
    );
    assert_eq!(parse_reply(&error(0), ends(V4), 9), Ok(None));
    assert_eq!(
        parse_reply(&message(libc::NLMSG_DONE as u16, &[]), ends(V4), 9),
        Ok(None)
    );
}

fn never(_: &[Ends]) -> Option<u32> {
    panic!("/proc is slow and only for kernels that don't answer")
}

#[test]
fn asks_for_each_way_a_socket_may_be_listed() {
    let asked = RefCell::new(vec![]);
    let resolver = Resolver::new(|ends: Ends, probe: bool| {
        asked.borrow_mut().push((ends, probe));
        match ends.0 {
            _ if probe => Ok(None),
            local if local.is_ipv6() && local.port() == 52024 => Ok(Some(1003)),
            _ => Err(libc::ENOENT),
        }
    });
    let ways = [ends(V4), ends(MAPPED)];
    assert_eq!(resolver.resolve(&ways, never), Some(1003));
    // The first miss needs a probe: is there no socket, or no support?
    assert_eq!(
        asked.take(),
        [(ways[0], false), (ways[0], true), (ways[1], false)]
    );
    assert_eq!(resolver.resolve(&ways, never), Some(1003));
    assert_eq!(asked.take(), [(ways[0], false), (ways[1], false)]);
    // Unknown sockets stay unknown.
    assert_eq!(
        resolver.resolve(&[ends(["10.0.0.5:52025", V4[1]])], never),
        None
    );
}

#[test]
fn searches_proc_once_the_kernel_turns_out_not_to_answer() {
    let refused = Err(libc::ENOENT);
    let cases: [(Answer, Answer, usize, bool); 8] = [
        (Err(libc::ENOENT), refused, 2, true),
        (Err(libc::EACCES), Ok(None), 1, true),
        (Err(libc::EPERM), Ok(None), 1, true),
        (Err(libc::EPROTONOSUPPORT), Ok(None), 1, true),
        (Err(libc::EAFNOSUPPORT), Ok(None), 1, true),
        (Err(libc::EOPNOTSUPP), Ok(None), 1, true),
        // Not for good.
        (Err(libc::EIO), Ok(None), 1, false),
        (Err(libc::EPROTO), Ok(None), 1, false),
    ];
    for (answer, probed, questions, for_good) in cases {
        let asked = Cell::new(0);
        let resolver = Resolver::new(|_, probe: bool| {
            asked.set(asked.get() + 1);
            if probe { probed } else { answer }
        });
        for round in 1..=2 {
            assert_eq!(resolver.resolve(&[ends(V4)], |_| Some(1000)), Some(1000));
            assert_eq!(
                asked.get(),
                if for_good {
                    questions
                } else {
                    questions * round
                }
            );
        }
        assert_eq!(resolver.kernel_answers.get(), for_good.then_some(&false));
    }
}
