//! Whose a connection to the filter is, so one user can't take all of its
//! connections.
//!
//! Queries the kernel directly via `NETLINK_SOCK_DIAG` (`SOCK_DIAG_BY_FAMILY`
//! with `inet_diag_req_v2` and `IPPROTO_TCP`) using a bounded pool of reusable
//! netlink sockets for O(1) exact 4-tuple lookups. When `NETLINK_SOCK_DIAG` or
//! `tcp_diag` is unavailable (for example inside a restricted container or
//! minimal kernel), permanently falls back to scanning `/proc/net/tcp{,6}`.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Maximum number of idle `NETLINK_SOCK_DIAG` sockets retained in the shared pool.
const MAX_POOL_SIZE: usize = 32;

/// `SOCK_DIAG_BY_FAMILY` from `<linux/sock_diag.h>`.
const SOCK_DIAG_BY_FAMILY: u16 = 20;
/// `INET_DIAG_NOCOOKIE` from `<linux/inet_diag.h>`.
const INET_DIAG_NOCOOKIE: u32 = u32::MAX;

/// `sizeof(struct nlmsghdr)` (16 bytes).
const NLMSG_HDRLEN: usize = 16;
/// `sizeof(struct inet_diag_req_v2)` (56 bytes).
const INET_DIAG_REQ_V2_LEN: usize = 56;
/// Total length of a `SOCK_DIAG_BY_FAMILY` request (`nlmsghdr` + `inet_diag_req_v2`).
const DIAG_REQ_LEN: usize = NLMSG_HDRLEN + INET_DIAG_REQ_V2_LEN;
/// `sizeof(struct inet_diag_msg)` (72 bytes).
const INET_DIAG_MSG_LEN: usize = 72;
/// `NLM_F_DUMP = NLM_F_ROOT | NLM_F_MATCH`.
const NLM_F_DUMP: u16 = (libc::NLM_F_ROOT | libc::NLM_F_MATCH) as u16;

/// Kernel `NETLINK_SOCK_DIAG` availability state.
const AVAIL_UNKNOWN: u8 = 0;
const AVAIL_YES: u8 = 1;
const AVAIL_NO: u8 = 2;

/// Shared resolver instance used by [`owner`].
static RESOLVER: LazyLock<OwnerResolver<NetlinkPool>> =
    LazyLock::new(|| OwnerResolver::new(NetlinkPool::new(MAX_POOL_SIZE)));

/// A single `AF_INET` or `AF_INET6` exact 4-tuple query for `NETLINK_SOCK_DIAG`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DiagQuery {
    pub(super) family: u8,
    pub(super) sport: u16,
    pub(super) dport: u16,
    pub(super) src: [u8; 16],
    pub(super) dst: [u8; 16],
}

impl DiagQuery {
    fn v4(local: Ipv4Addr, sport: u16, remote: Ipv4Addr, dport: u16) -> Self {
        let mut src = [0u8; 16];
        let mut dst = [0u8; 16];
        src[..4].copy_from_slice(&local.octets());
        dst[..4].copy_from_slice(&remote.octets());
        Self {
            family: libc::AF_INET as u8,
            sport,
            dport,
            src,
            dst,
        }
    }

    fn v6(local: Ipv6Addr, sport: u16, remote: Ipv6Addr, dport: u16) -> Self {
        Self {
            family: libc::AF_INET6 as u8,
            sport,
            dport,
            src: local.octets(),
            dst: remote.octets(),
        }
    }
}

/// Which address-family `NETLINK_SOCK_DIAG` queries to issue, and in what order,
/// matching [`tables_for`].
pub(super) fn diag_queries_for(local: SocketAddr, remote: SocketAddr) -> [Option<DiagQuery>; 2] {
    match (local.ip().to_canonical(), remote.ip().to_canonical()) {
        (IpAddr::V6(l6), IpAddr::V6(r6)) => [
            Some(DiagQuery::v6(l6, local.port(), r6, remote.port())),
            None,
        ],
        (IpAddr::V4(l4), IpAddr::V4(r4)) => {
            let q4 = DiagQuery::v4(l4, local.port(), r4, remote.port());
            let q6 = DiagQuery::v6(
                l4.to_ipv6_mapped(),
                local.port(),
                r4.to_ipv6_mapped(),
                remote.port(),
            );
            if local.is_ipv6() || remote.is_ipv6() {
                [Some(q6), Some(q4)]
            } else {
                [Some(q4), Some(q6)]
            }
        }
        _ => [None, None],
    }
}

/// Serialize a `SOCK_DIAG_BY_FAMILY` exact 4-tuple `inet_diag_req_v2` message.
pub(super) fn encode_diag_req(query: &DiagQuery, seq: u32) -> [u8; DIAG_REQ_LEN] {
    let mut buf = [0u8; DIAG_REQ_LEN];
    // struct nlmsghdr (16 bytes, native endian)
    buf[0..4].copy_from_slice(&(DIAG_REQ_LEN as u32).to_ne_bytes());
    buf[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    buf[6..8].copy_from_slice(&(libc::NLM_F_REQUEST as u16).to_ne_bytes());
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    // nlmsg_pid = 0 (buf[12..16])

    // struct inet_diag_req_v2 (56 bytes)
    let req = &mut buf[NLMSG_HDRLEN..];
    req[0] = query.family;
    req[1] = libc::IPPROTO_TCP as u8;
    // idiag_ext = 0 (req[2]), pad = 0 (req[3])
    req[4..8].copy_from_slice(&u32::MAX.to_ne_bytes()); // idiag_states: all TCP states

    // struct inet_diag_sockid (48 bytes at req[8..56])
    req[8..10].copy_from_slice(&query.sport.to_be_bytes());
    req[10..12].copy_from_slice(&query.dport.to_be_bytes());
    req[12..28].copy_from_slice(&query.src);
    req[28..44].copy_from_slice(&query.dst);
    // idiag_if = 0 (req[44..48])
    req[48..52].copy_from_slice(&INET_DIAG_NOCOOKIE.to_ne_bytes());
    req[52..56].copy_from_slice(&INET_DIAG_NOCOOKIE.to_ne_bytes());
    buf
}

/// Serialize a zero-state `NLM_F_DUMP` request to probe whether the kernel has
/// `tcp_diag` loaded. When `tcp_diag` is present, the kernel skips all socket
/// tables (since `idiag_states == 0`) and immediately replies with `NLMSG_DONE`;
/// when absent, it replies with `NLMSG_ERROR(-ENOENT)`.
pub(super) fn encode_probe_req(family: u8, seq: u32) -> [u8; DIAG_REQ_LEN] {
    let mut buf = [0u8; DIAG_REQ_LEN];
    buf[0..4].copy_from_slice(&(DIAG_REQ_LEN as u32).to_ne_bytes());
    buf[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    buf[6..8].copy_from_slice(&((libc::NLM_F_REQUEST as u16) | NLM_F_DUMP).to_ne_bytes());
    buf[8..12].copy_from_slice(&seq.to_ne_bytes());
    let req = &mut buf[NLMSG_HDRLEN..];
    req[0] = family;
    req[1] = libc::IPPROTO_TCP as u8;
    // idiag_states = 0
    buf
}

/// Parsed reply from a `NETLINK_SOCK_DIAG` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiagResponse {
    /// Exact 4-tuple matched and returned `idiag_uid`.
    Found(u32),
    /// Response was well-formed but did not match the requested 4-tuple.
    NotFound,
    /// `NLMSG_DONE` (returned by the capability probe when `tcp_diag` is present).
    Done,
    /// `NLMSG_ERROR` carrying a positive POSIX errno (e.g. `libc::ENOENT`).
    KernelError(i32),
}

/// Transport or framing error on a `NETLINK_SOCK_DIAG` socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiagError {
    /// Failed to open a `NETLINK_SOCK_DIAG` socket (`errno`).
    Open(i32),
    /// Socket I/O error during `sendto`/`recvfrom` (`errno`).
    Io(i32),
    /// Truncated, malformed, or out-of-sequence netlink reply.
    ProtocolDesync,
}

/// Parse a netlink response buffer for an exact `SOCK_DIAG_BY_FAMILY` query.
pub(super) fn parse_diag_response(
    buf: &[u8],
    expected_seq: u32,
    query: &DiagQuery,
) -> Result<DiagResponse, DiagError> {
    if buf.len() < NLMSG_HDRLEN {
        return Err(DiagError::ProtocolDesync);
    }
    let nlmsg_len = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let nlmsg_type = u16::from_ne_bytes([buf[4], buf[5]]);
    let nlmsg_seq = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);

    if nlmsg_len < NLMSG_HDRLEN || nlmsg_len > buf.len() || nlmsg_seq != expected_seq {
        return Err(DiagError::ProtocolDesync);
    }

    match nlmsg_type {
        x if x == libc::NLMSG_ERROR as u16 => {
            if nlmsg_len < NLMSG_HDRLEN + 4 {
                return Err(DiagError::ProtocolDesync);
            }
            let err = i32::from_ne_bytes([buf[16], buf[17], buf[18], buf[19]]);
            if err == 0 {
                // Unexpected ACK with no payload for a diag query.
                return Err(DiagError::ProtocolDesync);
            }
            Ok(DiagResponse::KernelError(err.saturating_neg()))
        }
        x if x == libc::NLMSG_DONE as u16 => Ok(DiagResponse::Done),
        SOCK_DIAG_BY_FAMILY => {
            if nlmsg_len < NLMSG_HDRLEN + INET_DIAG_MSG_LEN {
                return Err(DiagError::ProtocolDesync);
            }
            let msg = &buf[NLMSG_HDRLEN..NLMSG_HDRLEN + INET_DIAG_MSG_LEN];
            let family = msg[0];
            if family != query.family {
                return Ok(DiagResponse::NotFound);
            }
            // struct inet_diag_sockid starts at offset 4 within inet_diag_msg.
            let sport = u16::from_be_bytes([msg[4], msg[5]]);
            let dport = u16::from_be_bytes([msg[6], msg[7]]);
            if sport != query.sport || dport != query.dport {
                return Ok(DiagResponse::NotFound);
            }
            let addr_len = if family == libc::AF_INET as u8 { 4 } else { 16 };
            if msg[8..8 + addr_len] != query.src[..addr_len]
                || msg[24..24 + addr_len] != query.dst[..addr_len]
            {
                return Ok(DiagResponse::NotFound);
            }
            // idiag_uid is at offset 64..68 within inet_diag_msg.
            let uid = u32::from_ne_bytes([msg[64], msg[65], msg[66], msg[67]]);
            Ok(DiagResponse::Found(uid))
        }
        _ => Err(DiagError::ProtocolDesync),
    }
}

/// Parse a response to [`encode_probe_req`].
fn parse_probe_response(buf: &[u8], expected_seq: u32) -> Result<DiagResponse, DiagError> {
    if buf.len() < NLMSG_HDRLEN {
        return Err(DiagError::ProtocolDesync);
    }
    let nlmsg_len = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let nlmsg_type = u16::from_ne_bytes([buf[4], buf[5]]);
    let nlmsg_seq = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);

    if nlmsg_len < NLMSG_HDRLEN || nlmsg_len > buf.len() || nlmsg_seq != expected_seq {
        return Err(DiagError::ProtocolDesync);
    }

    match nlmsg_type {
        x if x == libc::NLMSG_ERROR as u16 => {
            if nlmsg_len < NLMSG_HDRLEN + 4 {
                return Err(DiagError::ProtocolDesync);
            }
            let err = i32::from_ne_bytes([buf[16], buf[17], buf[18], buf[19]]);
            if err == 0 {
                Ok(DiagResponse::Done)
            } else {
                Ok(DiagResponse::KernelError(err.saturating_neg()))
            }
        }
        x if x == libc::NLMSG_DONE as u16 => Ok(DiagResponse::Done),
        SOCK_DIAG_BY_FAMILY => Ok(DiagResponse::Done),
        _ => Err(DiagError::ProtocolDesync),
    }
}

/// Whether `errno` indicates that `NETLINK_SOCK_DIAG` / `tcp_diag` is
/// permanently unavailable on this host.
fn is_permanent_unavailable(errno: i32) -> bool {
    matches!(
        errno,
        libc::ENOENT
            | libc::EPROTONOSUPPORT
            | libc::EAFNOSUPPORT
            | libc::EACCES
            | libc::EPERM
            | libc::EOPNOTSUPP
    )
}

/// Whether `errno` from an exact query (excluding `ENOENT`, which is ambiguous
/// between "socket not found" and "missing `tcp_diag`") indicates permanent
/// unavailability.
fn is_permanent_query_error(errno: i32) -> bool {
    matches!(
        errno,
        libc::EPROTONOSUPPORT | libc::EAFNOSUPPORT | libc::EACCES | libc::EPERM | libc::EOPNOTSUPP
    )
}

/// An owned `NETLINK_SOCK_DIAG` socket with a monotonic sequence counter.
struct NetlinkSocket {
    fd: OwnedFd,
    seq: u32,
}

impl NetlinkSocket {
    fn open() -> Result<Self, DiagError> {
        // SAFETY: standard Linux netlink socket creation with SOCK_CLOEXEC.
        let raw = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                libc::NETLINK_SOCK_DIAG,
            )
        };
        if raw < 0 {
            let errno = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EINVAL);
            return Err(DiagError::Open(errno));
        }
        // SAFETY: `raw` is a newly created valid file descriptor owned exclusively here.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };

        // Guard against a stalled kernel/netlink call wedging a worker thread.
        let timeout = libc::timeval {
            tv_sec: 1,
            tv_usec: 0,
        };
        for opt in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            // SAFETY: valid fd and pointer to initialized `timeval`.
            let rc = unsafe {
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    opt,
                    (&raw const timeout).cast::<libc::c_void>(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if rc < 0 {
                let errno = std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EINVAL);
                return Err(DiagError::Io(errno));
            }
        }
        Ok(Self { fd, seq: 0 })
    }

    fn next_seq(&mut self) -> u32 {
        self.seq = self.seq.wrapping_add(1);
        if self.seq == 0 {
            self.seq = 1;
        }
        self.seq
    }

    fn send_to_kernel(&self, req: &[u8; DIAG_REQ_LEN]) -> Result<(), DiagError> {
        // SAFETY: `sockaddr_nl` is a plain C struct where zeroed bytes are valid.
        let mut dst: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        dst.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        dst.nl_pid = 0; // kernel
        dst.nl_groups = 0;

        loop {
            // SAFETY: valid fd, valid request slice, and valid initialized `sockaddr_nl`.
            let n = unsafe {
                libc::sendto(
                    self.fd.as_raw_fd(),
                    req.as_ptr().cast::<libc::c_void>(),
                    req.len(),
                    0,
                    (&raw const dst).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            };
            if n < 0 {
                let errno = std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EIO);
                if errno == libc::EINTR {
                    continue;
                }
                return Err(DiagError::Io(errno));
            }
            if n as usize != req.len() {
                return Err(DiagError::ProtocolDesync);
            }
            return Ok(());
        }
    }

    fn recv_from_kernel(&self, buf: &mut [u8]) -> Result<usize, DiagError> {
        loop {
            // SAFETY: `sockaddr_nl` is a plain C struct where zeroed bytes are valid.
            let mut src: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            let mut src_len = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
            // SAFETY: valid fd, writable buffer, and initialized `sockaddr_nl` / length.
            let n = unsafe {
                libc::recvfrom(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                    libc::MSG_TRUNC,
                    (&raw mut src).cast::<libc::sockaddr>(),
                    &raw mut src_len,
                )
            };
            if n < 0 {
                let errno = std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EIO);
                if errno == libc::EINTR {
                    continue;
                }
                return Err(DiagError::Io(errno));
            }
            let n = n as usize;
            if n > buf.len()
                || src_len < std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t
                || src.nl_family != libc::AF_NETLINK as libc::sa_family_t
                || src.nl_pid != 0
            {
                return Err(DiagError::ProtocolDesync);
            }
            return Ok(n);
        }
    }

    fn query(&mut self, query: &DiagQuery) -> Result<DiagResponse, DiagError> {
        let seq = self.next_seq();
        let req = encode_diag_req(query, seq);
        self.send_to_kernel(&req)?;
        let mut buf = [0u8; 4096];
        let n = self.recv_from_kernel(&mut buf)?;
        parse_diag_response(&buf[..n], seq, query)
    }

    fn probe(&mut self, family: u8) -> Result<DiagResponse, DiagError> {
        let seq = self.next_seq();
        let req = encode_probe_req(family, seq);
        self.send_to_kernel(&req)?;
        let mut buf = [0u8; 4096];
        let n = self.recv_from_kernel(&mut buf)?;
        parse_probe_response(&buf[..n], seq)
    }
}

/// Abstract socket used by [`DiagPool`] so pool checkout, reuse, and error
/// disposal can be unit tested without requiring a live `tcp_diag` kernel.
pub(super) trait DiagSocket: Sized {
    fn open() -> Result<Self, DiagError>;
    fn query(&mut self, query: &DiagQuery) -> Result<DiagResponse, DiagError>;
    fn probe(&mut self, family: u8) -> Result<DiagResponse, DiagError>;
}

impl DiagSocket for NetlinkSocket {
    fn open() -> Result<Self, DiagError> {
        NetlinkSocket::open()
    }

    fn query(&mut self, query: &DiagQuery) -> Result<DiagResponse, DiagError> {
        NetlinkSocket::query(self, query)
    }

    fn probe(&mut self, family: u8) -> Result<DiagResponse, DiagError> {
        NetlinkSocket::probe(self, family)
    }
}

/// Backend interface for [`OwnerResolver`].
pub(super) trait DiagBackend {
    fn query(&self, query: &DiagQuery) -> Result<DiagResponse, DiagError>;
    fn probe(&self, family: u8) -> Result<DiagResponse, DiagError>;
}

/// Bounded shared pool of `NETLINK_SOCK_DIAG` sockets.
pub(super) struct DiagPool<S> {
    idle: Mutex<Vec<S>>,
    max_idle: usize,
}

type NetlinkPool = DiagPool<NetlinkSocket>;

impl<S: DiagSocket> DiagPool<S> {
    pub(super) fn new(max_idle: usize) -> Self {
        Self {
            idle: Mutex::new(Vec::new()),
            max_idle,
        }
    }

    fn checkout(&self) -> Result<S, DiagError> {
        if let Some(sock) = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Ok(sock);
        }
        S::open()
    }

    fn checkin(&self, sock: S) {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        if idle.len() < self.max_idle {
            idle.push(sock);
        }
        // Otherwise `sock` is dropped here, closing its file descriptor.
    }

    #[cfg(test)]
    pub(super) fn idle_len(&self) -> usize {
        self.idle.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl<S: DiagSocket> DiagBackend for DiagPool<S> {
    fn query(&self, query: &DiagQuery) -> Result<DiagResponse, DiagError> {
        let mut sock = self.checkout()?;
        match sock.query(query) {
            Ok(resp) => {
                self.checkin(sock);
                Ok(resp)
            }
            Err(err) => {
                // Close dirty/errored socket instead of returning it to the pool.
                drop(sock);
                Err(err)
            }
        }
    }

    fn probe(&self, family: u8) -> Result<DiagResponse, DiagError> {
        // Run the one-time capability probe on an unpooled socket and always
        // drop it afterwards so any dump framing can never pollute pooled FDs.
        let mut sock = S::open()?;
        sock.probe(family)
    }
}

/// Coordinates `NETLINK_SOCK_DIAG` lookups with latched `/proc/net/tcp{,6}` fallback.
pub(super) struct OwnerResolver<B> {
    backend: B,
    availability: AtomicU8,
}

impl<B: DiagBackend> OwnerResolver<B> {
    pub(super) fn new(backend: B) -> Self {
        Self {
            backend,
            availability: AtomicU8::new(AVAIL_UNKNOWN),
        }
    }

    #[cfg(test)]
    pub(super) fn is_unavailable(&self) -> bool {
        self.availability.load(Ordering::Relaxed) == AVAIL_NO
    }

    #[cfg(test)]
    pub(super) fn is_available(&self) -> bool {
        self.availability.load(Ordering::Relaxed) == AVAIL_YES
    }

    fn resolve(&self, local: SocketAddr, remote: SocketAddr) -> Option<u32> {
        self.resolve_with(local, remote, owner_procfs)
    }

    pub(super) fn resolve_with<F>(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
        procfs: F,
    ) -> Option<u32>
    where
        F: FnOnce(SocketAddr, SocketAddr) -> Option<u32>,
    {
        let queries = diag_queries_for(local, remote);
        queries[0]?;
        if self.availability.load(Ordering::Relaxed) == AVAIL_NO {
            return procfs(local, remote);
        }

        for (idx, query) in queries.into_iter().flatten().enumerate() {
            match self.backend.query(&query) {
                Ok(DiagResponse::Found(uid)) => {
                    self.availability.store(AVAIL_YES, Ordering::Relaxed);
                    return Some(uid);
                }
                Ok(DiagResponse::NotFound) | Ok(DiagResponse::Done) => {
                    continue;
                }
                Ok(DiagResponse::KernelError(libc::ENOENT)) => {
                    // `ENOENT` on an exact lookup is either a normal miss or
                    // missing `tcp_diag`. If availability is still unknown,
                    // run the one-time O(1) dump probe to disambiguate.
                    if self.availability.load(Ordering::Relaxed) == AVAIL_UNKNOWN {
                        if self.confirm_available(query.family) {
                            continue;
                        }
                        return procfs(local, remote);
                    }
                    continue;
                }
                Ok(DiagResponse::KernelError(errno)) => {
                    // On a secondary dual-stack family probe (e.g. AF_INET6 on
                    // an IPv4-only host), EAFNOSUPPORT simply means no IPv6
                    // sockets exist.
                    if idx > 0 && errno == libc::EAFNOSUPPORT {
                        continue;
                    }
                    if is_permanent_query_error(errno) {
                        self.availability.store(AVAIL_NO, Ordering::Relaxed);
                    }
                    return procfs(local, remote);
                }
                Err(DiagError::Open(errno)) if is_permanent_unavailable(errno) => {
                    self.availability.store(AVAIL_NO, Ordering::Relaxed);
                    return procfs(local, remote);
                }
                Err(_) => {
                    // Transient I/O error or protocol desync: fall back for
                    // this connection without permanently disabling netlink.
                    return procfs(local, remote);
                }
            }
        }
        None
    }

    fn confirm_available(&self, family: u8) -> bool {
        match self.backend.probe(family) {
            Ok(DiagResponse::Done) | Ok(DiagResponse::Found(_)) => {
                self.availability.store(AVAIL_YES, Ordering::Relaxed);
                true
            }
            Ok(DiagResponse::KernelError(errno)) if is_permanent_unavailable(errno) => {
                self.availability.store(AVAIL_NO, Ordering::Relaxed);
                false
            }
            Err(DiagError::Open(errno)) if is_permanent_unavailable(errno) => {
                self.availability.store(AVAIL_NO, Ordering::Relaxed);
                false
            }
            _ => false,
        }
    }
}

/// Pre-formatted kernel `/proc/net/tcp{,6}` target address pairs in stack buffers.
enum Target {
    /// Canonical IPv4: may appear as 13-byte IPv4 in `/proc/net/tcp` or as
    /// 37-byte IPv4-mapped IPv6 in `/proc/net/tcp6`.
    V4 {
        v4: ([u8; 13], [u8; 13]),
        v6_mapped: ([u8; 37], [u8; 37]),
    },
    /// Native IPv6: only appears as 37-byte IPv6 in `/proc/net/tcp6`.
    V6 { v6: ([u8; 37], [u8; 37]) },
}

impl Target {
    fn new(local: SocketAddr, remote: SocketAddr) -> Option<Self> {
        match (local.ip().to_canonical(), remote.ip().to_canonical()) {
            (IpAddr::V4(l4), IpAddr::V4(r4)) => Some(Target::V4 {
                v4: (format_v4(l4, local.port()), format_v4(r4, remote.port())),
                v6_mapped: (
                    format_v6(l4.to_ipv6_mapped(), local.port()),
                    format_v6(r4.to_ipv6_mapped(), remote.port()),
                ),
            }),
            (IpAddr::V6(l6), IpAddr::V6(r6)) => Some(Target::V6 {
                v6: (format_v6(l6, local.port()), format_v6(r6, remote.port())),
            }),
            _ => None,
        }
    }

    #[inline]
    fn matches(&self, local: &[u8], remote: &[u8]) -> bool {
        match self {
            Target::V4 { v4, v6_mapped } => {
                (local == &v4.0[..] && remote == &v4.1[..])
                    || (local == &v6_mapped.0[..] && remote == &v6_mapped.1[..])
            }
            Target::V6 { v6 } => local == &v6.0[..] && remote == &v6.1[..],
        }
    }
}

/// Which `/proc/net/tcp{,6}` tables to search, and in what order, based on
/// the socket address family.
pub(super) fn tables_for(local: SocketAddr, remote: SocketAddr) -> &'static [&'static str] {
    match (local.ip().to_canonical(), remote.ip().to_canonical()) {
        (IpAddr::V6(_), IpAddr::V6(_)) => &["/proc/net/tcp6"],
        (IpAddr::V4(_), IpAddr::V4(_)) => {
            if local.is_ipv6() || remote.is_ipv6() {
                &["/proc/net/tcp6", "/proc/net/tcp"]
            } else {
                &["/proc/net/tcp", "/proc/net/tcp6"]
            }
        }
        _ => &[],
    }
}

/// The user whose socket connects from `local` to `remote` (the client's
/// own view: the firewall's redirect to the filter doesn't show there).
pub fn owner(local: SocketAddr, remote: SocketAddr) -> Option<u32> {
    RESOLVER.resolve(local, remote)
}

/// Fallback implementation that scans `/proc/net/tcp` and `/proc/net/tcp6`.
fn owner_procfs(local: SocketAddr, remote: SocketAddr) -> Option<u32> {
    let target = Target::new(local, remote)?;
    tables_for(local, remote).iter().find_map(|path| {
        let file = File::open(path).ok()?;
        owner_in_reader_target(BufReader::new(file), &target)
    })
}

/// [`owner`] in the text of `/proc/net/tcp` or `/proc/net/tcp6`.
#[cfg(test)]
pub fn owner_in(table: &str, local: SocketAddr, remote: SocketAddr) -> Option<u32> {
    let target = Target::new(local, remote)?;
    table
        .lines()
        .skip(1)
        .find_map(|line| match_line(line, &target))
}

#[cfg(test)]
pub(super) fn owner_in_reader<R: BufRead>(
    reader: R,
    local: SocketAddr,
    remote: SocketAddr,
) -> Option<u32> {
    let target = Target::new(local, remote)?;
    owner_in_reader_target(reader, &target)
}

fn owner_in_reader_target<R: BufRead>(mut reader: R, target: &Target) -> Option<u32> {
    let mut line = String::new();
    // Skip header line.
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Some(uid) = match_line(&line, target) {
            return Some(uid);
        }
    }
}

#[inline]
fn match_line(line: &str, target: &Target) -> Option<u32> {
    let mut fields = line.split_ascii_whitespace();
    let _sl = fields.next()?;
    let local = fields.next()?;
    let remote = fields.next()?;
    if !target.matches(local.as_bytes(), remote.as_bytes()) {
        return None;
    }
    // Column 7 (uid) is 4 fields after column 2 (rem_address).
    fields.nth(4)?.parse().ok()
}

/// Write a 32-bit word as 8 uppercase hex digits.
#[inline]
fn write_u32_hex(buf: &mut [u8], word: u32) {
    for (i, slot) in buf[..8].iter_mut().enumerate() {
        let shift = (7 - i) * 4;
        *slot = HEX[((word >> shift) & 0xF) as usize];
    }
}

/// Write a 16-bit port as 4 uppercase hex digits.
#[inline]
fn write_u16_hex(buf: &mut [u8], port: u16) {
    for (i, slot) in buf[..4].iter_mut().enumerate() {
        let shift = (3 - i) * 4;
        *slot = HEX[((port >> shift) & 0xF) as usize];
    }
}

/// Format an IPv4 address and port as `/proc/net/tcp` writes it:
/// `0100007F:0050`, with the address as a 32-bit host-order word.
fn format_v4(ip: Ipv4Addr, port: u16) -> [u8; 13] {
    let mut buf = [0u8; 13];
    write_u32_hex(&mut buf[0..8], u32::from_ne_bytes(ip.octets()));
    buf[8] = b':';
    write_u16_hex(&mut buf[9..13], port);
    buf
}

/// Format an IPv6 address and port as `/proc/net/tcp6` writes it:
/// four 32-bit host-order words followed by `:PORT`.
fn format_v6(ip: Ipv6Addr, port: u16) -> [u8; 37] {
    let mut buf = [0u8; 37];
    let octets = ip.octets();
    for i in 0..4 {
        let word = u32::from_ne_bytes([
            octets[i * 4],
            octets[i * 4 + 1],
            octets[i * 4 + 2],
            octets[i * 4 + 3],
        ]);
        write_u32_hex(&mut buf[i * 8..i * 8 + 8], word);
    }
    buf[32] = b':';
    write_u16_hex(&mut buf[33..37], port);
    buf
}
