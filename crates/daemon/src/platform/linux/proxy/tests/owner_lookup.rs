use std::sync::atomic::AtomicUsize;

use super::super::*;

fn build_inet_diag_msg(
    seq: u32,
    family: u8,
    sport: u16,
    dport: u16,
    src: [u8; 16],
    dst: [u8; 16],
    uid: u32,
) -> Vec<u8> {
    let mut buf = vec![0u8; 16 + 72];
    let len = buf.len() as u32;
    buf[0..4].copy_from_slice(&len.to_ne_bytes());
    buf[4..6].copy_from_slice(&20u16.to_ne_bytes()); // SOCK_DIAG_BY_FAMILY
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    let msg = &mut buf[16..];
    msg[0] = family;
    msg[1] = 1; // TCP_ESTABLISHED
    msg[4..6].copy_from_slice(&sport.to_be_bytes());
    msg[6..8].copy_from_slice(&dport.to_be_bytes());
    msg[8..24].copy_from_slice(&src);
    msg[24..40].copy_from_slice(&dst);
    msg[64..68].copy_from_slice(&uid.to_ne_bytes());
    buf
}

fn build_nlmsg_error(seq: u32, err: i32) -> Vec<u8> {
    let mut buf = vec![0u8; 20];
    let len = buf.len() as u32;
    buf[0..4].copy_from_slice(&len.to_ne_bytes());
    buf[4..6].copy_from_slice(&(libc::NLMSG_ERROR as u16).to_ne_bytes());
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    buf[16..20].copy_from_slice(&err.to_ne_bytes());
    buf
}

#[test]
fn finds_whose_a_connection_is() {
    let table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0277 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1
   1: 0500000A:CB38 0100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 2 1
";
    let from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let other: SocketAddr = "192.168.0.2:443".parse().unwrap();
    if cfg!(target_endian = "little") {
        assert_eq!(owner::owner_in(table, from, to), Some(1000));
        assert_eq!(owner::owner_in(table, from, other), None);
    }

    // A real connection, over IPv4 and IPv6.
    let me = unsafe { libc::getuid() };
    for at in ["127.0.0.1:0", "[::1]:0"] {
        let Ok(l) = TcpListener::bind(at) else {
            continue;
        };
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let found = owner::owner(c.local_addr().unwrap(), c.peer_addr().unwrap());
        assert_eq!(found, Some(me), "{at}");
    }
}

#[test]
fn owner_table_order_and_ipv6_matching() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let mapped_from: SocketAddr = "[::ffff:10.0.0.5]:52024".parse().unwrap();
    let mapped_to: SocketAddr = "[::ffff:192.168.0.1]:443".parse().unwrap();

    // Address-family-aware table search ordering.
    assert_eq!(owner::tables_for(v6_from, v6_to), &["/proc/net/tcp6"]);
    assert_eq!(
        owner::tables_for(v4_from, v4_to),
        &["/proc/net/tcp", "/proc/net/tcp6"]
    );
    assert_eq!(
        owner::tables_for(mapped_from, mapped_to),
        &["/proc/net/tcp6", "/proc/net/tcp"]
    );
    assert!(owner::tables_for(v4_from, v6_to).is_empty());

    if cfg!(target_endian = "little") {
        let tcp6_table = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:CB38 B80D0120000000000000000001000000:01BB 01 00000000:00000000 00:00000000 00000000  1002        0 10 1
   1: 0000000000000000FFFF00000500000A:CB38 0000000000000000FFFF00000100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1003        0 11 1
";
        let tcp4_table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0500000A:CB38 0100A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1004        0 12 1
";
        // Native IPv6 match.
        assert_eq!(owner::owner_in(tcp6_table, v6_from, v6_to), Some(1002));
        // IPv4 query matching an IPv4-mapped IPv6 row in /proc/net/tcp6.
        assert_eq!(owner::owner_in(tcp6_table, v4_from, v4_to), Some(1003));
        // IPv4-mapped IPv6 query matching both /proc/net/tcp6 and /proc/net/tcp.
        assert_eq!(
            owner::owner_in(tcp6_table, mapped_from, mapped_to),
            Some(1003)
        );
        assert_eq!(
            owner::owner_in(tcp4_table, mapped_from, mapped_to),
            Some(1004)
        );

        // Buffered reader stops scanning immediately upon an early match.
        let mut big = String::from(tcp4_table);
        for i in 1..200 {
            big.push_str(&format!(
                "{i:4}: 0100007F:{i:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 {i} 1\n"
            ));
        }
        let mut cursor = io::Cursor::new(big.as_bytes());
        assert_eq!(
            owner::owner_in_reader(&mut cursor, v4_from, v4_to),
            Some(1004)
        );
        assert!(
            (cursor.position() as usize) < big.len(),
            "reader should stop after matching row without consuming remaining lines"
        );
    }
}

#[test]
fn diag_queries_match_tables_for_order() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let mapped_from: SocketAddr = "[::ffff:10.0.0.5]:52024".parse().unwrap();
    let mapped_to: SocketAddr = "[::ffff:192.168.0.1]:443".parse().unwrap();

    // Native IPv6: AF_INET6 only.
    let q_v6 = owner::diag_queries_for(v6_from, v6_to);
    assert_eq!(q_v6[0].unwrap().family, libc::AF_INET6 as u8);
    assert!(q_v6[1].is_none());

    // Canonical IPv4: AF_INET first, then IPv4-mapped AF_INET6.
    let q_v4 = owner::diag_queries_for(v4_from, v4_to);
    assert_eq!(q_v4[0].unwrap().family, libc::AF_INET as u8);
    assert_eq!(q_v4[1].unwrap().family, libc::AF_INET6 as u8);
    assert_eq!(&q_v4[0].unwrap().src[..4], &[10, 0, 0, 5]);
    assert_eq!(
        q_v4[1].unwrap().src,
        Ipv4Addr::new(10, 0, 0, 5).to_ipv6_mapped().octets()
    );

    // IPv4-mapped IPv6: AF_INET6 first, then AF_INET.
    let q_mapped = owner::diag_queries_for(mapped_from, mapped_to);
    assert_eq!(q_mapped[0].unwrap().family, libc::AF_INET6 as u8);
    assert_eq!(q_mapped[1].unwrap().family, libc::AF_INET as u8);

    // Mixed canonical families: no queries.
    let q_mixed = owner::diag_queries_for(v4_from, v6_to);
    assert!(q_mixed[0].is_none() && q_mixed[1].is_none());
}

#[test]
fn inet_diag_req_v2_serialization() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let q4 = owner::diag_queries_for(v4_from, v4_to)[0].unwrap();
    let raw = owner::encode_diag_req(&q4, 42);

    assert_eq!(raw.len(), 72);
    assert_eq!(u32::from_ne_bytes(raw[0..4].try_into().unwrap()), 72);
    assert_eq!(u16::from_ne_bytes(raw[4..6].try_into().unwrap()), 20); // SOCK_DIAG_BY_FAMILY
    assert_eq!(
        u16::from_ne_bytes(raw[6..8].try_into().unwrap()),
        libc::NLM_F_REQUEST as u16
    );
    assert_eq!(u32::from_ne_bytes(raw[8..12].try_into().unwrap()), 42);
    assert_eq!(u32::from_ne_bytes(raw[12..16].try_into().unwrap()), 0);

    // inet_diag_req_v2 header
    assert_eq!(raw[16], libc::AF_INET as u8);
    assert_eq!(raw[17], libc::IPPROTO_TCP as u8);
    assert_eq!(raw[18], 0);
    assert_eq!(raw[19], 0);
    assert_eq!(
        u32::from_ne_bytes(raw[20..24].try_into().unwrap()),
        u32::MAX
    );

    // inet_diag_sockid (big-endian ports + network-order addresses + NOCOOKIE)
    assert_eq!(u16::from_be_bytes(raw[24..26].try_into().unwrap()), 52024);
    assert_eq!(u16::from_be_bytes(raw[26..28].try_into().unwrap()), 443);
    assert_eq!(&raw[28..32], &[10, 0, 0, 5]);
    assert_eq!(&raw[32..44], &[0u8; 12]);
    assert_eq!(&raw[44..48], &[192, 168, 0, 1]);
    assert_eq!(&raw[48..60], &[0u8; 12]);
    assert_eq!(u32::from_ne_bytes(raw[60..64].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_ne_bytes(raw[64..68].try_into().unwrap()),
        u32::MAX
    );
    assert_eq!(
        u32::from_ne_bytes(raw[68..72].try_into().unwrap()),
        u32::MAX
    );

    // Zero-state dump probe request
    let probe = owner::encode_probe_req(libc::AF_INET as u8, 7);
    assert_eq!(
        u16::from_ne_bytes(probe[6..8].try_into().unwrap()),
        (libc::NLM_F_REQUEST | libc::NLM_F_ROOT | libc::NLM_F_MATCH) as u16
    );
    assert_eq!(u32::from_ne_bytes(probe[20..24].try_into().unwrap()), 0);
}

#[test]
fn inet_diag_msg_response_parsing() {
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();
    let q4 = owner::diag_queries_for(v4_from, v4_to)[0].unwrap();

    // Exact IPv4 match (even with trailing netlink attributes).
    let mut ok_msg = build_inet_diag_msg(9, libc::AF_INET as u8, 52024, 443, q4.src, q4.dst, 1000);
    ok_msg.extend_from_slice(&[0u8; 16]);
    let total_len = ok_msg.len() as u32;
    ok_msg[0..4].copy_from_slice(&total_len.to_ne_bytes());
    assert_eq!(
        owner::parse_diag_response(&ok_msg, 9, &q4),
        Ok(owner::DiagResponse::Found(1000))
    );

    // Exact IPv6 match.
    let v6_from: SocketAddr = "[::1]:52024".parse().unwrap();
    let v6_to: SocketAddr = "[2001:db8::1]:443".parse().unwrap();
    let q6 = owner::diag_queries_for(v6_from, v6_to)[0].unwrap();
    let ok_v6 = build_inet_diag_msg(11, libc::AF_INET6 as u8, 52024, 443, q6.src, q6.dst, 1002);
    assert_eq!(
        owner::parse_diag_response(&ok_v6, 11, &q6),
        Ok(owner::DiagResponse::Found(1002))
    );

    // Mismatched 4-tuple (port or address) must not return a UID.
    let wrong_port = build_inet_diag_msg(9, libc::AF_INET as u8, 52025, 443, q4.src, q4.dst, 1000);
    assert_eq!(
        owner::parse_diag_response(&wrong_port, 9, &q4),
        Ok(owner::DiagResponse::NotFound)
    );
    let mut wrong_dst = q4.dst;
    wrong_dst[3] = 2;
    let wrong_addr =
        build_inet_diag_msg(9, libc::AF_INET as u8, 52024, 443, q4.src, wrong_dst, 1000);
    assert_eq!(
        owner::parse_diag_response(&wrong_addr, 9, &q4),
        Ok(owner::DiagResponse::NotFound)
    );

    // Sequence mismatch and truncated messages are protocol desyncs.
    assert_eq!(
        owner::parse_diag_response(&ok_msg, 10, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(
        owner::parse_diag_response(&ok_msg[..12], 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(
        owner::parse_diag_response(&ok_msg[..40], 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );

    // NLMSG_ERROR carries negative errno; 0 is unexpected desync.
    let enoent = build_nlmsg_error(9, -libc::ENOENT);
    assert_eq!(
        owner::parse_diag_response(&enoent, 9, &q4),
        Ok(owner::DiagResponse::KernelError(libc::ENOENT))
    );
    let ack = build_nlmsg_error(9, 0);
    assert_eq!(
        owner::parse_diag_response(&ack, 9, &q4),
        Err(owner::DiagError::ProtocolDesync)
    );
}

#[test]
fn diag_ipv4_mapped_ipv6_probing() {
    #[derive(Default)]
    struct DualStackBackend {
        seen_families: Mutex<Vec<u8>>,
        probes: AtomicUsize,
    }

    impl owner::DiagBackend for DualStackBackend {
        fn query(&self, query: &owner::DiagQuery) -> Result<owner::DiagResponse, owner::DiagError> {
            self.seen_families.lock().unwrap().push(query.family);
            if query.family == libc::AF_INET as u8 {
                Ok(owner::DiagResponse::KernelError(libc::ENOENT))
            } else {
                Ok(owner::DiagResponse::Found(1003))
            }
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            Ok(owner::DiagResponse::Done)
        }
    }

    let resolver = owner::OwnerResolver::new(DualStackBackend::default());
    let v4_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let v4_to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    let mut procfs_calls = 0;
    let uid = resolver.resolve_with(v4_from, v4_to, |_, _| {
        procfs_calls += 1;
        Some(9999)
    });
    assert_eq!(uid, Some(1003));
    assert_eq!(procfs_calls, 0);
    assert!(resolver.is_available());

    // Subsequent call skips capability probe since availability is now known.
    let uid2 = resolver.resolve_with(v4_from, v4_to, |_, _| {
        procfs_calls += 1;
        Some(9999)
    });
    assert_eq!(uid2, Some(1003));
    assert_eq!(procfs_calls, 0);
}

#[test]
fn diag_fallback_and_latching_on_unavailable_errors() {
    struct ErrorBackend {
        query_result: Result<owner::DiagResponse, owner::DiagError>,
        probe_result: Result<owner::DiagResponse, owner::DiagError>,
        query_calls: Arc<AtomicUsize>,
        probe_calls: Arc<AtomicUsize>,
    }

    impl Default for ErrorBackend {
        fn default() -> Self {
            Self {
                query_result: Ok(owner::DiagResponse::Done),
                probe_result: Ok(owner::DiagResponse::Done),
                query_calls: Arc::new(AtomicUsize::new(0)),
                probe_calls: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl owner::DiagBackend for ErrorBackend {
        fn query(
            &self,
            _query: &owner::DiagQuery,
        ) -> Result<owner::DiagResponse, owner::DiagError> {
            self.query_calls.fetch_add(1, Ordering::Relaxed);
            self.query_result
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            self.probe_calls.fetch_add(1, Ordering::Relaxed);
            self.probe_result
        }
    }

    let from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    let cases = [
        (
            Ok(owner::DiagResponse::KernelError(libc::ENOENT)),
            Ok(owner::DiagResponse::KernelError(libc::ENOENT)),
            1usize,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EACCES)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EPERM)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EPROTONOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Ok(owner::DiagResponse::KernelError(libc::EAFNOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Err(owner::DiagError::Open(libc::EACCES)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
        (
            Err(owner::DiagError::Open(libc::EPROTONOSUPPORT)),
            Ok(owner::DiagResponse::Done),
            0,
        ),
    ];

    for (query_result, probe_result, expected_probes) in cases {
        let backend = ErrorBackend {
            query_result,
            probe_result,
            ..Default::default()
        };
        let query_calls = Arc::clone(&backend.query_calls);
        let probe_calls = Arc::clone(&backend.probe_calls);
        let resolver = owner::OwnerResolver::new(backend);

        let mut procfs_calls = 0;
        let uid1 = resolver.resolve_with(from, to, |_, _| {
            procfs_calls += 1;
            Some(1000)
        });
        assert_eq!(uid1, Some(1000));
        assert_eq!(procfs_calls, 1);
        assert!(resolver.is_unavailable());
        assert_eq!(query_calls.load(Ordering::Relaxed), 1);
        assert_eq!(probe_calls.load(Ordering::Relaxed), expected_probes);

        // Second lookup must bypass netlink completely because fallback is latched.
        let uid2 = resolver.resolve_with(from, to, |_, _| {
            procfs_calls += 1;
            Some(1000)
        });
        assert_eq!(uid2, Some(1000));
        assert_eq!(procfs_calls, 2);
        assert_eq!(query_calls.load(Ordering::Relaxed), 1);
        assert_eq!(probe_calls.load(Ordering::Relaxed), expected_probes);
    }
}

#[test]
fn diag_pool_recovers_after_socket_error_and_desync() {
    static OPENED: AtomicUsize = AtomicUsize::new(0);
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    static NEXT_MODE: AtomicUsize = AtomicUsize::new(0);

    #[derive(Default)]
    struct FakeSocket {
        id: usize,
    }

    impl Drop for FakeSocket {
        fn drop(&mut self) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl owner::DiagSocket for FakeSocket {
        fn open() -> Result<Self, owner::DiagError> {
            let id = OPENED.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(Self { id })
        }

        fn query(
            &mut self,
            _query: &owner::DiagQuery,
        ) -> Result<owner::DiagResponse, owner::DiagError> {
            match NEXT_MODE.load(Ordering::Relaxed) {
                0 => Ok(owner::DiagResponse::Found(self.id as u32)),
                1 => Err(owner::DiagError::Io(libc::EIO)),
                _ => Err(owner::DiagError::ProtocolDesync),
            }
        }

        fn probe(&mut self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            Ok(owner::DiagResponse::Done)
        }
    }

    OPENED.store(0, Ordering::Relaxed);
    DROPPED.store(0, Ordering::Relaxed);
    NEXT_MODE.store(0, Ordering::Relaxed);

    let pool = owner::DiagPool::<FakeSocket>::new(2);
    let q = owner::diag_queries_for(
        "10.0.0.5:52024".parse().unwrap(),
        "192.168.0.1:443".parse().unwrap(),
    )[0]
    .unwrap();

    // Two sequential healthy queries reuse the same socket (#1).
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(1))
    );
    assert_eq!(pool.idle_len(), 1);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(1))
    );
    assert_eq!(OPENED.load(Ordering::Relaxed), 1);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 0);

    // I/O error drops socket #1 instead of returning it to the pool.
    NEXT_MODE.store(1, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Err(owner::DiagError::Io(libc::EIO))
    );
    assert_eq!(pool.idle_len(), 0);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 1);

    // Next healthy query opens a fresh socket (#2) and caches it.
    NEXT_MODE.store(0, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(2))
    );
    assert_eq!(pool.idle_len(), 1);

    // Protocol desync drops socket #2, then a fresh socket (#3) recovers.
    NEXT_MODE.store(2, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Err(owner::DiagError::ProtocolDesync)
    );
    assert_eq!(pool.idle_len(), 0);
    assert_eq!(DROPPED.load(Ordering::Relaxed), 2);

    NEXT_MODE.store(0, Ordering::Relaxed);
    assert_eq!(
        owner::DiagBackend::query(&pool, &q),
        Ok(owner::DiagResponse::Found(3))
    );
    assert_eq!(pool.idle_len(), 1);
}

#[test]
fn diag_enabled_does_not_scan_procfs_regression() {
    #[derive(Default)]
    struct EnabledBackend {
        hit_port: u16,
    }

    impl owner::DiagBackend for EnabledBackend {
        fn query(&self, query: &owner::DiagQuery) -> Result<owner::DiagResponse, owner::DiagError> {
            if query.family == libc::AF_INET as u8 && query.sport == self.hit_port {
                Ok(owner::DiagResponse::Found(1000))
            } else {
                Ok(owner::DiagResponse::KernelError(libc::ENOENT))
            }
        }

        fn probe(&self, _family: u8) -> Result<owner::DiagResponse, owner::DiagError> {
            Ok(owner::DiagResponse::Done)
        }
    }

    let resolver = owner::OwnerResolver::new(EnabledBackend { hit_port: 52024 });
    let hit_from: SocketAddr = "10.0.0.5:52024".parse().unwrap();
    let miss_from: SocketAddr = "10.0.0.5:52025".parse().unwrap();
    let to: SocketAddr = "192.168.0.1:443".parse().unwrap();

    // Hit resolves via netlink without touching procfs.
    let uid = resolver.resolve_with(hit_from, to, |_, _| {
        panic!("procfs fallback must not run when NETLINK_SOCK_DIAG is enabled")
    });
    assert_eq!(uid, Some(1000));
    assert!(resolver.is_available());

    // Miss also stays on netlink and returns None (fail-closed) without scanning procfs.
    let miss = resolver.resolve_with(miss_from, to, |_, _| {
        panic!("procfs fallback must not run on miss when NETLINK_SOCK_DIAG is enabled")
    });
    assert_eq!(miss, None);
}
