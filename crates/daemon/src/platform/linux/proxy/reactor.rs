//! Event-driven Linux `epoll` reactor and non-blocking connection state machine.
//!
//! Replaces per-connection blocking OS threads and 32 KiB per-connection heap
//! buffers with a fixed pool of 1 to 4 `epoll` reactor threads, one reusable
//! 16 KiB read scratch buffer per reactor, on-demand bounded 32 KiB write
//! queues, a per-reactor deadline heap, and `eventfd` rule-update wakeups.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use super::lookup::{LOOKUP_WORKERS, LookupInbox, LookupPool, LookupResult};
use super::sites::{ip_literal, is_name, local_network};
use super::{
    BlockedState, HANDSHAKE, IDLE, Kind, MARK, METER_TOUCH_INTERVAL_MS, Shared, Slot, original_dst,
};
use crate::webfilter::{
    BlockMeta, ClientHelloReader, HttpGate, Sites, Stop, WebRules, block_response,
};

/// Upper bound on reactor threads per [`super::Proxy`].
const MAX_REACTORS: usize = 4;
/// Reusable per-reactor read scratch buffer size.
const SCRATCH_SIZE: usize = 16 * 1024;
/// Maximum buffered write bytes per direction before applying backpressure.
pub(super) const MAX_WRITE_BUF: usize = 32 * 1024;
/// Backoff when `accept()` hits a transient resource limit (`EMFILE`/`ENOMEM`).
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);
/// Number of `epoll_event` slots drained per `epoll_wait` syscall.
const EPOLL_BATCH: usize = 128;

const TAG_WAKE: u64 = 0;
const TAG_LISTENER: u64 = 1;
const TAG_CLIENT: u64 = 2;
const TAG_UPSTREAM: u64 = 3;

#[inline]
fn encode_token(tag: u64, id: u64) -> u64 {
    (id << 2) | (tag & 0x3)
}

#[inline]
fn decode_token(token: u64) -> (u64, u64) {
    (token & 0x3, token >> 2)
}

/// Safe wrapper around a non-blocking `EFD_CLOEXEC` Linux `eventfd`.
pub(super) struct EventFd {
    fd: OwnedFd,
}

impl EventFd {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: standard Linux eventfd creation with non-blocking and CLOEXEC flags.
        let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid file descriptor owned exclusively here.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self { fd })
    }

    pub(super) fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub(super) fn notify(&self) {
        let val = 1u64.to_ne_bytes();
        loop {
            // SAFETY: valid fd and 8-byte buffer for eventfd write.
            let n = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    val.as_ptr().cast::<libc::c_void>(),
                    val.len(),
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
            }
            return;
        }
    }

    pub(super) fn drain(&self) {
        let mut buf = [0u8; 8];
        loop {
            // SAFETY: valid fd and 8-byte writable buffer for eventfd read.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
        }
    }
}

/// Safe wrapper around a Linux `EPOLL_CLOEXEC` epoll instance.
struct Epoll {
    fd: OwnedFd,
}

impl Epoll {
    fn new() -> io::Result<Self> {
        // SAFETY: standard Linux epoll_create1 with CLOEXEC.
        let raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid file descriptor owned exclusively here.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self { fd })
    }

    fn add(&self, fd: RawFd, events: u32, token: u64) -> io::Result<()> {
        let mut ev = libc::epoll_event { events, u64: token };
        // SAFETY: valid epoll fd, target fd, and initialized epoll_event.
        let rc = unsafe { libc::epoll_ctl(self.fd.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut ev) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn modify(&self, fd: RawFd, events: u32, token: u64) -> io::Result<()> {
        let mut ev = libc::epoll_event { events, u64: token };
        // SAFETY: valid epoll fd, target fd, and initialized epoll_event.
        let rc = unsafe { libc::epoll_ctl(self.fd.as_raw_fd(), libc::EPOLL_CTL_MOD, fd, &mut ev) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn delete(&self, fd: RawFd) {
        // SAFETY: valid epoll fd; null event pointer is valid for EPOLL_CTL_DEL on Linux >= 2.6.9.
        unsafe {
            libc::epoll_ctl(
                self.fd.as_raw_fd(),
                libc::EPOLL_CTL_DEL,
                fd,
                std::ptr::null_mut(),
            );
        }
    }

    fn wait(&self, events: &mut [libc::epoll_event], timeout_ms: i32) -> io::Result<usize> {
        // SAFETY: valid epoll fd and writable slice of epoll_event.
        let n = unsafe {
            libc::epoll_wait(
                self.fd.as_raw_fd(),
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                timeout_ms,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(0);
            }
            return Err(err);
        }
        Ok(n as usize)
    }
}

/// On-demand bounded write queue: holds zero heap allocation when idle and
/// frees its buffer immediately once drained.
#[derive(Default)]
struct WriteQueue {
    buf: Option<Vec<u8>>,
    pos: usize,
    stalled_since: Option<Instant>,
}

impl WriteQueue {
    fn is_empty(&self) -> bool {
        self.buf.as_ref().is_none_or(|b| self.pos >= b.len())
    }

    fn len(&self) -> usize {
        self.buf
            .as_ref()
            .map_or(0, |b| b.len().saturating_sub(self.pos))
    }

    fn is_full(&self) -> bool {
        self.len() >= MAX_WRITE_BUF
    }

    fn remaining_capacity(&self) -> usize {
        MAX_WRITE_BUF.saturating_sub(self.len())
    }

    fn stall_deadline(&self, idle: Duration) -> Option<Instant> {
        self.stalled_since.map(|t| t + idle)
    }

    fn push(&mut self, data: &[u8], now: Instant) {
        if data.is_empty() {
            return;
        }
        if self.stalled_since.is_none() {
            self.stalled_since = Some(now);
        }
        match &mut self.buf {
            Some(buf) => {
                if self.pos > 0 {
                    buf.drain(..self.pos);
                    self.pos = 0;
                }
                buf.extend_from_slice(data);
            }
            None => {
                self.buf = Some(data.to_vec());
                self.pos = 0;
            }
        }
    }

    /// Write `data` directly to `stream` when the queue is empty, allocating
    /// a pending buffer only for any unwritten tail on `WouldBlock`.
    fn write_or_queue(
        &mut self,
        stream: &TcpStream,
        data: &[u8],
        now: Instant,
    ) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.is_empty() {
            let mut written = 0;
            while written < data.len() {
                match (&*stream).write(&data[written..]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(k) => written += k,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            if written < data.len() {
                self.push(&data[written..], now);
            }
            return Ok(written);
        }
        self.push(data, now);
        self.flush(stream, now)
    }

    fn flush(&mut self, stream: &TcpStream, now: Instant) -> io::Result<usize> {
        let Some(buf) = self.buf.as_mut() else {
            return Ok(0);
        };
        let mut written = 0;
        while self.pos < buf.len() {
            match (&*stream).write(&buf[self.pos..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(k) => {
                    self.pos += k;
                    written += k;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        if self.pos >= buf.len() {
            self.buf = None;
            self.pos = 0;
            self.stalled_since = None;
        } else if written > 0 {
            self.stalled_since = Some(now);
        }
        Ok(written)
    }
}

/// Non-blocking [`Sites`] implementation for `HttpGate` that never blocks on
/// DNS cache misses; instead it records the uncached host for offloading to
/// [`LookupPool`].
struct NonBlockingRoute<'a> {
    shared: &'a Shared,
    blocked: Arc<BlockedState>,
    dst: IpAddr,
    resolved: Option<(&'a str, bool)>,
    dns_miss: RefCell<Option<String>>,
}

impl<'a> NonBlockingRoute<'a> {
    fn new(shared: &'a Shared, dst: IpAddr, resolved: Option<(&'a str, bool)>) -> Self {
        Self {
            shared,
            blocked: shared.blocked(),
            dst,
            resolved,
            dns_miss: RefCell::new(None),
        }
    }

    fn take_dns_miss(&self) -> Option<String> {
        self.dns_miss.borrow_mut().take()
    }
}

impl Sites for NonBlockingRoute<'_> {
    fn blocked(&self, host: &str) -> bool {
        self.blocked.rules.is_blocked(host)
    }

    fn reaches(&self, host: &str) -> bool {
        if let Some(ip) = ip_literal(host) {
            return ip.to_canonical() == self.dst.to_canonical() && local_network(self.dst);
        }
        if !is_name(host) {
            return false;
        }
        if let Some((resolved_host, allowed)) = self.resolved
            && resolved_host == host
        {
            return allowed;
        }
        match self.shared.names.check_cached(host, self.dst) {
            Some(allowed) => allowed,
            None => {
                *self.dns_miss.borrow_mut() = Some(host.to_string());
                false
            }
        }
    }

    fn observed(&self, host: &str) {
        self.shared.record_metered_host(host);
    }
}

/// Start a non-blocking outgoing TCP connection with `SO_MARK = MARK` and
/// `TCP_NODELAY`. Returns `(stream, connected_immediately)`.
fn connect_marked_nonblocking(dst: SocketAddr) -> io::Result<(TcpStream, bool)> {
    let socket = Socket::new(Domain::for_address(dst), Type::STREAM, Some(Protocol::TCP))?;
    // Needs CAP_NET_ADMIN; without it (e.g. unprivileged tests) the uid rule
    // is what keeps the connection from being redirected again.
    let _ = socket.set_mark(MARK);
    socket.set_nonblocking(true)?;
    let connected = match socket.connect(&SockAddr::from(dst)) {
        Ok(()) => true,
        Err(e) if e.raw_os_error() == Some(libc::EINPROGRESS) => false,
        Err(e) => return Err(e),
    };
    let stream: TcpStream = socket.into();
    stream.set_nodelay(true).ok();
    Ok((stream, connected))
}

#[derive(Clone, Copy)]
pub(super) struct ReactorTimeouts {
    pub(super) handshake: Duration,
    pub(super) idle: Duration,
}

impl Default for ReactorTimeouts {
    fn default() -> Self {
        Self {
            handshake: HANDSHAKE,
            idle: IDLE,
        }
    }
}

/// Connection handoff into a reactor thread.
pub(super) enum IncomingConn {
    Accepted {
        client: TcpStream,
        kind: Kind,
        dst: SocketAddr,
        slot: Slot,
    },
    #[cfg(test)]
    Handle {
        client: TcpStream,
        kind: Kind,
        dst: SocketAddr,
    },
    #[cfg(test)]
    Relay {
        client: TcpStream,
        upstream: TcpStream,
        gate: Option<HttpGate>,
        dst_ip: IpAddr,
        hosts: Vec<String>,
    },
}

/// Handle used by the acceptor reactor (or tests) to dispatch connections to a
/// specific reactor thread.
pub(super) struct ReactorHandle {
    incoming: Arc<Mutex<VecDeque<IncomingConn>>>,
    wake: Arc<EventFd>,
}

impl ReactorHandle {
    pub(super) fn submit(&self, conn: IncomingConn) {
        self.incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(conn);
        self.wake.notify();
    }
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct TimerEntry {
    deadline: Instant,
    conn_id: u64,
    generation: u64,
}

enum ConnState {
    /// Waiting for `owner::owner` lookup from [`LookupPool`].
    ResolvingOwner { kind: Kind, dst: SocketAddr },
    /// Incrementally reading a TLS ClientHello from `client`.
    ReadingTlsHello {
        dst: SocketAddr,
        reader: ClientHelloReader,
    },
    /// Waiting for DNS resolution of the TLS SNI host from [`LookupPool`].
    ResolvingTlsDns {
        dst: SocketAddr,
        host: String,
        raw: Vec<u8>,
    },
    /// Incrementally reading the first plain-HTTP request through `HttpGate`.
    ReadingHttpFirst {
        dst: SocketAddr,
        gate: Box<HttpGate>,
        out: Vec<u8>,
        dns_pending: bool,
    },
    /// Flushing an HTTP 403/302 refusal page to `client`, then closing.
    SendingRefusal { queue: WriteQueue },
    /// Waiting for non-blocking upstream `connect()` to finish.
    ConnectingUpstream {
        upstream: TcpStream,
        upstream_events: u32,
        dst_ip: IpAddr,
        initial_out: Vec<u8>,
        gate: Option<Box<HttpGate>>,
        hosts: Vec<String>,
    },
    /// Full-duplex non-blocking relay between `client` and `upstream`.
    Relaying {
        upstream: TcpStream,
        upstream_events: u32,
        dst_ip: IpAddr,
        hosts: Vec<String>,
        gate: Option<Box<HttpGate>>,
        upgrade_probe: Option<Vec<u8>>,
        dns_pending: bool,
        to_upstream: WriteQueue,
        to_client: WriteQueue,
        client_eof: bool,
        upstream_eof: bool,
        client_shutdown_wr: bool,
        upstream_shutdown_wr: bool,
        last_activity: Instant,
        last_meter: Option<Instant>,
    },
}

struct Conn {
    client: TcpStream,
    client_events: u32,
    client_registered: bool,
    slot: Option<Slot>,
    deadline: Instant,
    deadline_gen: u64,
    state: ConnState,
}

impl Conn {
    fn effective_deadline(&self, idle: Duration) -> Instant {
        match &self.state {
            ConnState::Relaying {
                last_activity,
                to_upstream,
                to_client,
                ..
            } => {
                let mut d = *last_activity + idle;
                if let Some(s) = to_upstream.stall_deadline(idle) {
                    d = d.min(s);
                }
                if let Some(s) = to_client.stall_deadline(idle) {
                    d = d.min(s);
                }
                d
            }
            _ => self.deadline,
        }
    }

    fn is_relaying(&self) -> bool {
        matches!(self.state, ConnState::Relaying { .. })
    }

    fn matches_blocked(&self, blocked: &BlockedState) -> bool {
        let hosts: &[String] = match &self.state {
            ConnState::Relaying { hosts, .. } | ConnState::ConnectingUpstream { hosts, .. } => {
                hosts
            }
            ConnState::ResolvingTlsDns { host, .. } => std::slice::from_ref(host),
            _ => return false,
        };
        hosts.iter().any(|h| blocked.rules.is_blocked(h))
    }
}

struct ListenerEntry {
    listener: TcpListener,
    kind: Kind,
    paused: bool,
}

struct Reactor {
    epoll: Epoll,
    wake: Arc<EventFd>,
    shared: Weak<Shared>,
    lookup: Arc<LookupPool>,
    lookup_inbox: Arc<LookupInbox>,
    incoming: Arc<Mutex<VecDeque<IncomingConn>>>,
    listeners: Vec<ListenerEntry>,
    accept_resume_at: Option<Instant>,
    dispatch_targets: Vec<ReactorHandle>,
    dispatch_rr: AtomicUsize,
    conns: HashMap<u64, Conn>,
    next_conn_id: u64,
    timers: BinaryHeap<Reverse<TimerEntry>>,
    seen_blocked_gen: u64,
    timeouts: ReactorTimeouts,
    exit_when_empty: bool,
    scratch: Box<[u8; SCRATCH_SIZE]>,
    http_out: Vec<u8>,
}

impl Reactor {
    #[allow(clippy::too_many_arguments)]
    fn new(
        shared: &Arc<Shared>,
        lookup: Arc<LookupPool>,
        wake: Arc<EventFd>,
        incoming: Arc<Mutex<VecDeque<IncomingConn>>>,
        listeners: Vec<(TcpListener, Kind)>,
        dispatch_targets: Vec<ReactorHandle>,
        timeouts: ReactorTimeouts,
        exit_when_empty: bool,
    ) -> io::Result<Self> {
        let epoll = Epoll::new()?;
        epoll.add(
            wake.as_raw_fd(),
            libc::EPOLLIN as u32,
            encode_token(TAG_WAKE, 0),
        )?;
        let mut listener_entries = Vec::with_capacity(listeners.len());
        for (idx, (listener, kind)) in listeners.into_iter().enumerate() {
            listener.set_nonblocking(true)?;
            epoll.add(
                listener.as_raw_fd(),
                libc::EPOLLIN as u32,
                encode_token(TAG_LISTENER, idx as u64),
            )?;
            listener_entries.push(ListenerEntry {
                listener,
                kind,
                paused: false,
            });
        }
        let lookup_inbox = Arc::new(LookupInbox::new(Arc::clone(&wake)));
        let seen_blocked_gen = shared.blocked_gen();
        Ok(Self {
            epoll,
            wake,
            shared: Arc::downgrade(shared),
            lookup,
            lookup_inbox,
            incoming,
            listeners: listener_entries,
            accept_resume_at: None,
            dispatch_targets,
            dispatch_rr: AtomicUsize::new(0),
            conns: HashMap::new(),
            next_conn_id: 1,
            timers: BinaryHeap::new(),
            seen_blocked_gen,
            timeouts,
            exit_when_empty,
            scratch: Box::new([0u8; SCRATCH_SIZE]),
            http_out: Vec::new(),
        })
    }

    fn run(mut self) {
        let mut events = vec![libc::epoll_event { events: 0, u64: 0 }; EPOLL_BATCH];
        let mut pending_incoming = Vec::new();
        let mut pending_lookups = Vec::new();

        loop {
            let Some(shared) = self.shared.upgrade() else {
                break;
            };
            if shared.is_shutdown() {
                break;
            }

            let now = Instant::now();
            self.resume_paused_listeners(now);
            self.expire_timers(now, &shared);

            if self.exit_when_empty && self.conns.is_empty() {
                let has_incoming = !self
                    .incoming
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                if !has_incoming {
                    break;
                }
            }

            let timeout_ms = self.next_timeout_ms(now);
            drop(shared);

            let n = match self.epoll.wait(&mut events, timeout_ms) {
                Ok(n) => n,
                Err(_) => break,
            };

            let Some(shared) = self.shared.upgrade() else {
                break;
            };
            if shared.is_shutdown() {
                break;
            }

            let now = Instant::now();
            for ev in &events[..n] {
                let (tag, id) = decode_token(ev.u64);
                let mask = ev.events;
                match tag {
                    TAG_WAKE => {
                        self.wake.drain();
                        self.handle_wake(&shared, now, &mut pending_incoming, &mut pending_lookups);
                    }
                    TAG_LISTENER => {
                        self.handle_accept(id as usize, &shared, now);
                    }
                    TAG_CLIENT => {
                        self.handle_client_event(id, mask, &shared, now);
                    }
                    TAG_UPSTREAM => {
                        self.handle_upstream_event(id, mask, &shared, now);
                    }
                    _ => {}
                }
            }
        }

        // Cleanly tear down any remaining connections on shutdown.
        let ids: Vec<u64> = self.conns.keys().copied().collect();
        let shared = self.shared.upgrade();
        for id in ids {
            self.close_conn(id, shared.as_deref(), true);
        }
        if let Some(shared) = shared {
            shared.unregister_reactor(&self.wake);
        }
    }

    fn next_timeout_ms(&mut self, now: Instant) -> i32 {
        let mut next: Option<Instant> = self.accept_resume_at;
        while let Some(Reverse(top)) = self.timers.peek() {
            match self.conns.get(&top.conn_id) {
                Some(conn) if conn.deadline_gen == top.generation => {
                    next = Some(match next {
                        Some(d) => d.min(top.deadline),
                        None => top.deadline,
                    });
                    break;
                }
                _ => {
                    self.timers.pop();
                }
            }
        }
        match next {
            None => -1,
            Some(deadline) => match deadline.checked_duration_since(now) {
                None => 0,
                Some(d) => d.as_millis().clamp(1, i32::MAX as u128) as i32,
            },
        }
    }

    fn schedule_timer(&mut self, conn_id: u64, deadline: Instant) {
        if let Some(conn) = self.conns.get_mut(&conn_id) {
            conn.deadline = deadline;
            conn.deadline_gen = conn.deadline_gen.wrapping_add(1);
            let generation = conn.deadline_gen;
            self.timers.push(Reverse(TimerEntry {
                deadline,
                conn_id,
                generation,
            }));
        }
    }

    fn expire_timers(&mut self, now: Instant, shared: &Shared) {
        while let Some(Reverse(top)) = self.timers.peek() {
            if top.deadline > now {
                break;
            }
            let Some(Reverse(entry)) = self.timers.pop() else {
                break;
            };
            let Some(conn) = self.conns.get(&entry.conn_id) else {
                continue;
            };
            if conn.deadline_gen != entry.generation {
                continue;
            }
            let effective = conn.effective_deadline(self.timeouts.idle);
            if effective <= now {
                self.close_conn(entry.conn_id, Some(shared), true);
            } else {
                self.schedule_timer(entry.conn_id, effective);
            }
        }
    }

    fn resume_paused_listeners(&mut self, now: Instant) {
        let Some(resume_at) = self.accept_resume_at else {
            return;
        };
        if now < resume_at {
            return;
        }
        self.accept_resume_at = None;
        for (idx, entry) in self.listeners.iter_mut().enumerate() {
            if entry.paused {
                let _ = self.epoll.modify(
                    entry.listener.as_raw_fd(),
                    libc::EPOLLIN as u32,
                    encode_token(TAG_LISTENER, idx as u64),
                );
                entry.paused = false;
            }
        }
    }

    fn pause_listeners(&mut self, now: Instant) {
        self.accept_resume_at = Some(now + ACCEPT_BACKOFF);
        for (idx, entry) in self.listeners.iter_mut().enumerate() {
            if !entry.paused {
                let _ = self.epoll.modify(
                    entry.listener.as_raw_fd(),
                    0,
                    encode_token(TAG_LISTENER, idx as u64),
                );
                entry.paused = true;
            }
        }
    }

    fn handle_accept(&mut self, idx: usize, shared: &Arc<Shared>, now: Instant) {
        let Some(entry) = self.listeners.get(idx) else {
            return;
        };
        let kind = entry.kind;
        loop {
            let Some(entry) = self.listeners.get(idx) else {
                return;
            };
            match entry.listener.accept() {
                Ok((client, _)) => {
                    let Ok(dst) = original_dst(&client) else {
                        continue;
                    };
                    if dst.ip().is_loopback() && shared.ports.contains(&dst.port()) {
                        continue;
                    }
                    let Some(slot) = Slot::take_global(shared) else {
                        shared.warn_busy();
                        continue;
                    };
                    if client.set_nonblocking(true).is_err() {
                        continue;
                    }
                    let _ = client.set_nodelay(true);
                    let incoming = IncomingConn::Accepted {
                        client,
                        kind,
                        dst,
                        slot,
                    };
                    if self.dispatch_targets.is_empty() {
                        self.accept_incoming(incoming, shared, now);
                    } else {
                        let total = self.dispatch_targets.len() + 1;
                        let target = self.dispatch_rr.fetch_add(1, Ordering::Relaxed) % total;
                        if target == 0 {
                            self.accept_incoming(incoming, shared, now);
                        } else {
                            self.dispatch_targets[target - 1].submit(incoming);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    // Out of files or memory: pause listener briefly without stalling active relays.
                    self.pause_listeners(now);
                    break;
                }
            }
        }
    }

    fn handle_wake(
        &mut self,
        shared: &Arc<Shared>,
        now: Instant,
        pending_incoming: &mut Vec<IncomingConn>,
        pending_lookups: &mut Vec<LookupResult>,
    ) {
        pending_incoming.clear();
        {
            let mut inc = self.incoming.lock().unwrap_or_else(|e| e.into_inner());
            pending_incoming.extend(inc.drain(..));
        }
        for conn in pending_incoming.drain(..) {
            self.accept_incoming(conn, shared, now);
        }

        pending_lookups.clear();
        self.lookup_inbox.drain_into(pending_lookups);
        for res in pending_lookups.drain(..) {
            self.handle_lookup_result(res, shared, now);
        }

        let current_gen = shared.blocked_gen();
        if current_gen != self.seen_blocked_gen {
            self.seen_blocked_gen = current_gen;
            let blocked = shared.blocked();
            let to_close: Vec<u64> = self
                .conns
                .iter()
                .filter(|(_, c)| c.matches_blocked(&blocked))
                .map(|(&id, _)| id)
                .collect();
            for id in to_close {
                self.close_conn(id, Some(shared), true);
            }
        }
    }

    fn accept_incoming(&mut self, incoming: IncomingConn, _shared: &Arc<Shared>, now: Instant) {
        let conn_id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1);
        match incoming {
            IncomingConn::Accepted {
                client,
                kind,
                dst,
                slot,
            } => {
                let Ok(peer) = client.peer_addr() else {
                    return;
                };
                let conn = Conn {
                    client,
                    client_events: 0,
                    client_registered: false,
                    slot: Some(slot),
                    deadline: now + self.timeouts.handshake,
                    deadline_gen: 0,
                    state: ConnState::ResolvingOwner { kind, dst },
                };
                self.conns.insert(conn_id, conn);
                self.schedule_timer(conn_id, now + self.timeouts.handshake);
                self.lookup
                    .lookup_owner(conn_id, peer, dst, Arc::clone(&self.lookup_inbox));
            }
            #[cfg(test)]
            IncomingConn::Handle { client, kind, dst } => {
                if dst.ip().is_loopback() && _shared.ports.contains(&dst.port()) {
                    return;
                }
                if client.set_nonblocking(true).is_err() {
                    return;
                }
                let _ = client.set_nodelay(true);
                let state = match kind {
                    Kind::Tls => ConnState::ReadingTlsHello {
                        dst,
                        reader: ClientHelloReader::default(),
                    },
                    Kind::Http => ConnState::ReadingHttpFirst {
                        dst,
                        gate: Box::new(HttpGate::default()),
                        out: Vec::new(),
                        dns_pending: false,
                    },
                };
                let conn = Conn {
                    client,
                    client_events: 0,
                    client_registered: false,
                    slot: None,
                    deadline: now + self.timeouts.handshake,
                    deadline_gen: 0,
                    state,
                };
                self.conns.insert(conn_id, conn);
                self.schedule_timer(conn_id, now + self.timeouts.handshake);
                if self
                    .set_client_interest(conn_id, (libc::EPOLLIN | libc::EPOLLRDHUP) as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(_shared), true);
                }
            }
            #[cfg(test)]
            IncomingConn::Relay {
                client,
                upstream,
                gate,
                dst_ip,
                hosts,
            } => {
                let blocked = _shared.blocked();
                if hosts.iter().any(|h| blocked.rules.is_blocked(h)) {
                    let _ = client.shutdown(Shutdown::Both);
                    let _ = upstream.shutdown(Shutdown::Both);
                    return;
                }
                if client.set_nonblocking(true).is_err() || upstream.set_nonblocking(true).is_err()
                {
                    return;
                }
                let _ = client.set_nodelay(true);
                let _ = upstream.set_nodelay(true);
                let awaiting = gate.as_ref().is_some_and(HttpGate::awaiting_upgrade);
                let conn = Conn {
                    client,
                    client_events: 0,
                    client_registered: false,
                    slot: None,
                    deadline: now + self.timeouts.idle,
                    deadline_gen: 0,
                    state: ConnState::Relaying {
                        upstream,
                        upstream_events: 0,
                        dst_ip,
                        hosts,
                        gate: gate.map(Box::new),
                        upgrade_probe: awaiting.then(|| Vec::with_capacity(16)),
                        dns_pending: false,
                        to_upstream: WriteQueue::default(),
                        to_client: WriteQueue::default(),
                        client_eof: false,
                        upstream_eof: false,
                        client_shutdown_wr: false,
                        upstream_shutdown_wr: false,
                        last_activity: now,
                        last_meter: None,
                    },
                };
                _shared.inc_active_relays();
                self.conns.insert(conn_id, conn);
                self.schedule_timer(conn_id, now + self.timeouts.idle);
                if self.update_relay_interests(conn_id).is_err() {
                    self.close_conn(conn_id, Some(_shared), true);
                }
            }
        }
    }

    fn handle_lookup_result(&mut self, res: LookupResult, shared: &Arc<Shared>, now: Instant) {
        match res {
            LookupResult::Owner { conn_id, uid } => {
                let Some(conn) = self.conns.get_mut(&conn_id) else {
                    return;
                };
                let ConnState::ResolvingOwner { kind, dst } = conn.state else {
                    return;
                };
                let Some(uid) = uid else {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                };
                if let Some(slot) = &mut conn.slot
                    && !slot.assign_user(uid)
                {
                    shared.warn_busy();
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                shared.busy_warned.store(false, Ordering::Relaxed);
                conn.state = match kind {
                    Kind::Tls => ConnState::ReadingTlsHello {
                        dst,
                        reader: ClientHelloReader::default(),
                    },
                    Kind::Http => ConnState::ReadingHttpFirst {
                        dst,
                        gate: Box::new(HttpGate::default()),
                        out: Vec::new(),
                        dns_pending: false,
                    },
                };
                if self
                    .set_client_interest(conn_id, (libc::EPOLLIN | libc::EPOLLRDHUP) as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            LookupResult::Resolve {
                conn_id,
                host,
                allowed,
            } => {
                let Some(conn) = self.conns.get(&conn_id) else {
                    return;
                };
                match &conn.state {
                    ConnState::ResolvingTlsDns { .. } => {
                        let Some(conn) = self.conns.get_mut(&conn_id) else {
                            return;
                        };
                        let ConnState::ResolvingTlsDns { dst, host, raw } = std::mem::replace(
                            &mut conn.state,
                            ConnState::SendingRefusal {
                                queue: WriteQueue::default(),
                            },
                        ) else {
                            return;
                        };
                        let blocked = shared.blocked();
                        if blocked.rules.is_blocked(&host) {
                            self.record_and_refuse_tls(conn_id, &host, &blocked, shared);
                            return;
                        }
                        if !allowed {
                            shared.refused.fetch_add(1, Ordering::Relaxed);
                            self.close_conn(conn_id, Some(shared), true);
                            return;
                        }
                        shared.record_metered_host(&host);
                        self.start_upstream_connect(
                            conn_id,
                            dst,
                            raw,
                            None,
                            vec![host],
                            shared,
                            now,
                        );
                    }
                    ConnState::ReadingHttpFirst {
                        dns_pending: true, ..
                    } => {
                        self.drive_http_first(conn_id, &[], Some((&host, allowed)), shared, now);
                    }
                    ConnState::Relaying {
                        dns_pending: true, ..
                    } => {
                        self.drive_http_relay(conn_id, &[], Some((&host, allowed)), shared, now);
                    }
                    _ => {}
                }
            }
        }
    }

    fn set_client_interest(&mut self, conn_id: u64, events: u32) -> io::Result<()> {
        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return Ok(());
        };
        let token = encode_token(TAG_CLIENT, conn_id);
        if !conn.client_registered {
            self.epoll.add(conn.client.as_raw_fd(), events, token)?;
            conn.client_registered = true;
            conn.client_events = events;
        } else if conn.client_events != events {
            self.epoll.modify(conn.client.as_raw_fd(), events, token)?;
            conn.client_events = events;
        }
        Ok(())
    }

    fn set_upstream_interest(&mut self, conn_id: u64, events: u32) -> io::Result<()> {
        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return Ok(());
        };
        let token = encode_token(TAG_UPSTREAM, conn_id);
        let (fd, current) = match &mut conn.state {
            ConnState::ConnectingUpstream {
                upstream,
                upstream_events,
                ..
            }
            | ConnState::Relaying {
                upstream,
                upstream_events,
                ..
            } => (upstream.as_raw_fd(), upstream_events),
            _ => return Ok(()),
        };
        if *current == 0 {
            self.epoll.add(fd, events, token)?;
            *current = events;
        } else if *current != events {
            self.epoll.modify(fd, events, token)?;
            *current = events;
        }
        Ok(())
    }

    fn update_relay_interests(&mut self, conn_id: u64) -> io::Result<()> {
        let Some(conn) = self.conns.get(&conn_id) else {
            return Ok(());
        };
        let ConnState::Relaying {
            upgrade_probe,
            dns_pending,
            to_upstream,
            to_client,
            client_eof,
            upstream_eof,
            ..
        } = &conn.state
        else {
            return Ok(());
        };

        let mut c_ev = libc::EPOLLRDHUP as u32;
        if !*client_eof && !*dns_pending && upgrade_probe.is_none() && !to_upstream.is_full() {
            c_ev |= libc::EPOLLIN as u32;
        }
        if !to_client.is_empty() {
            c_ev |= libc::EPOLLOUT as u32;
        }

        let mut u_ev = libc::EPOLLRDHUP as u32;
        if !*upstream_eof && !to_client.is_full() {
            u_ev |= libc::EPOLLIN as u32;
        }
        if !to_upstream.is_empty() {
            u_ev |= libc::EPOLLOUT as u32;
        }

        self.set_client_interest(conn_id, c_ev)?;
        self.set_upstream_interest(conn_id, u_ev)?;
        Ok(())
    }

    fn close_conn(&mut self, conn_id: u64, shared: Option<&Shared>, abort: bool) {
        let Some(conn) = self.conns.remove(&conn_id) else {
            return;
        };
        if conn.is_relaying()
            && let Some(shared) = shared
        {
            shared.dec_active_relays();
        }
        if conn.client_registered {
            self.epoll.delete(conn.client.as_raw_fd());
        }
        if abort {
            let _ = conn.client.shutdown(Shutdown::Both);
        }
        match conn.state {
            ConnState::ConnectingUpstream { upstream, .. }
            | ConnState::Relaying { upstream, .. } => {
                self.epoll.delete(upstream.as_raw_fd());
                if abort {
                    let _ = upstream.shutdown(Shutdown::Both);
                }
            }
            _ => {}
        }
    }

    fn record_and_refuse_tls(
        &mut self,
        conn_id: u64,
        host: &str,
        blocked: &BlockedState,
        shared: &Shared,
    ) {
        let (rule, meta) = match blocked.match_host(host) {
            Some(m) => (m.rule, m.meta),
            None => (host.to_string(), None),
        };
        let block_id = meta.as_ref().map(|m| m.block_id.as_str());
        shared.record_blocked_host(host, &blocked.rules, block_id);
        shared.record_refusal(host, &rule, meta);
        shared.refused.fetch_add(1, Ordering::Relaxed);
        self.close_conn(conn_id, Some(shared), true);
    }

    fn send_http_refusal(
        &mut self,
        conn_id: u64,
        host: &str,
        meta: Option<&BlockMeta>,
        rules: &WebRules,
        shared: &Shared,
        now: Instant,
    ) {
        shared.refused.fetch_add(1, Ordering::Relaxed);
        let resp = block_response(host, meta, rules, deepwork_core::now());
        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return;
        };
        let mut queue = WriteQueue::default();
        match queue.write_or_queue(&conn.client, resp.as_bytes(), now) {
            Ok(_) if queue.is_empty() => {
                self.close_conn(conn_id, Some(shared), true);
            }
            Ok(_) => {
                conn.state = ConnState::SendingRefusal { queue };
                if self
                    .set_client_interest(conn_id, libc::EPOLLOUT as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            Err(_) => {
                self.close_conn(conn_id, Some(shared), true);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_upstream_connect(
        &mut self,
        conn_id: u64,
        dst: SocketAddr,
        initial_out: Vec<u8>,
        gate: Option<Box<HttpGate>>,
        hosts: Vec<String>,
        shared: &Arc<Shared>,
        now: Instant,
    ) {
        let Ok((upstream, connected)) = connect_marked_nonblocking(dst) else {
            self.close_conn(conn_id, Some(shared), true);
            return;
        };
        if connected {
            self.enter_relaying(
                conn_id,
                upstream,
                0,
                dst.ip(),
                initial_out,
                gate,
                hosts,
                shared,
                now,
            );
            return;
        }
        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return;
        };
        conn.state = ConnState::ConnectingUpstream {
            upstream,
            upstream_events: 0,
            dst_ip: dst.ip(),
            initial_out,
            gate,
            hosts,
        };
        // Reset handshake timer for the 10-second upstream connect deadline.
        self.schedule_timer(conn_id, now + self.timeouts.handshake);
        if self
            .set_client_interest(conn_id, libc::EPOLLRDHUP as u32)
            .is_err()
            || self
                .set_upstream_interest(conn_id, (libc::EPOLLOUT | libc::EPOLLRDHUP) as u32)
                .is_err()
        {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enter_relaying(
        &mut self,
        conn_id: u64,
        upstream: TcpStream,
        upstream_events: u32,
        dst_ip: IpAddr,
        initial_out: Vec<u8>,
        gate: Option<Box<HttpGate>>,
        hosts: Vec<String>,
        shared: &Shared,
        now: Instant,
    ) {
        let blocked = shared.blocked();
        if hosts.iter().any(|h| blocked.rules.is_blocked(h)) {
            self.epoll.delete(upstream.as_raw_fd());
            let _ = upstream.shutdown(Shutdown::Both);
            self.close_conn(conn_id, Some(shared), true);
            return;
        }
        let mut to_upstream = WriteQueue::default();
        if !initial_out.is_empty()
            && to_upstream
                .write_or_queue(&upstream, &initial_out, now)
                .is_err()
        {
            self.epoll.delete(upstream.as_raw_fd());
            let _ = upstream.shutdown(Shutdown::Both);
            self.close_conn(conn_id, Some(shared), true);
            return;
        }
        let awaiting = gate.as_deref().is_some_and(HttpGate::awaiting_upgrade);
        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return;
        };
        conn.state = ConnState::Relaying {
            upstream,
            upstream_events,
            dst_ip,
            hosts,
            gate,
            upgrade_probe: awaiting.then(|| Vec::with_capacity(16)),
            dns_pending: false,
            to_upstream,
            to_client: WriteQueue::default(),
            client_eof: false,
            upstream_eof: false,
            client_shutdown_wr: false,
            upstream_shutdown_wr: false,
            last_activity: now,
            last_meter: None,
        };
        shared.inc_active_relays();
        self.schedule_timer(conn_id, now + self.timeouts.idle);
        if self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn handle_client_event(&mut self, conn_id: u64, mask: u32, shared: &Arc<Shared>, now: Instant) {
        let Some(conn) = self.conns.get(&conn_id) else {
            return;
        };
        match &conn.state {
            ConnState::ReadingTlsHello { .. } => {
                if mask
                    & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR) as u32
                    != 0
                {
                    self.read_tls_hello(conn_id, shared, now);
                }
            }
            ConnState::ReadingHttpFirst { .. } => {
                if mask
                    & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR) as u32
                    != 0
                {
                    self.read_http_first(conn_id, shared, now);
                }
            }
            ConnState::SendingRefusal { .. } => {
                if mask & (libc::EPOLLERR | libc::EPOLLHUP) as u32 != 0 {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                if mask & libc::EPOLLOUT as u32 != 0 {
                    let done = match self.conns.get_mut(&conn_id) {
                        Some(conn) => {
                            let ConnState::SendingRefusal { queue } = &mut conn.state else {
                                return;
                            };
                            match queue.flush(&conn.client, now) {
                                Ok(_) => queue.is_empty(),
                                Err(_) => true,
                            }
                        }
                        None => return,
                    };
                    if done {
                        self.close_conn(conn_id, Some(shared), true);
                    }
                }
            }
            ConnState::ConnectingUpstream { .. } => {
                if mask & (libc::EPOLLERR | libc::EPOLLHUP | libc::EPOLLRDHUP) as u32 != 0 {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            ConnState::Relaying { .. } => {
                if mask & libc::EPOLLOUT as u32 != 0 {
                    self.flush_to_client(conn_id, shared, now);
                }
                if self.conns.contains_key(&conn_id)
                    && mask
                        & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)
                            as u32
                        != 0
                {
                    self.read_from_client(conn_id, shared, now);
                }
                if self.conns.contains_key(&conn_id) && mask & libc::EPOLLERR as u32 != 0 {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            _ => {}
        }
    }

    fn handle_upstream_event(
        &mut self,
        conn_id: u64,
        mask: u32,
        shared: &Arc<Shared>,
        now: Instant,
    ) {
        let Some(conn) = self.conns.get(&conn_id) else {
            return;
        };
        match &conn.state {
            ConnState::ConnectingUpstream { .. } => {
                let err = match &conn.state {
                    ConnState::ConnectingUpstream { upstream, .. } => upstream.take_error(),
                    _ => return,
                };
                if !matches!(err, Ok(None)) || (mask & libc::EPOLLERR as u32 != 0) {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                let Some(conn) = self.conns.get_mut(&conn_id) else {
                    return;
                };
                let ConnState::ConnectingUpstream {
                    upstream,
                    upstream_events,
                    dst_ip,
                    initial_out,
                    gate,
                    hosts,
                } = std::mem::replace(
                    &mut conn.state,
                    ConnState::SendingRefusal {
                        queue: WriteQueue::default(),
                    },
                )
                else {
                    return;
                };
                self.enter_relaying(
                    conn_id,
                    upstream,
                    upstream_events,
                    dst_ip,
                    initial_out,
                    gate,
                    hosts,
                    shared,
                    now,
                );
            }
            ConnState::Relaying { .. } => {
                if mask & libc::EPOLLOUT as u32 != 0 {
                    self.flush_to_upstream(conn_id, shared, now);
                }
                if self.conns.contains_key(&conn_id)
                    && mask
                        & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)
                            as u32
                        != 0
                {
                    self.read_from_upstream(conn_id, shared, now);
                }
                if self.conns.contains_key(&conn_id) && mask & libc::EPOLLERR as u32 != 0 {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            _ => {}
        }
    }

    fn read_tls_hello(&mut self, conn_id: u64, shared: &Arc<Shared>, now: Instant) {
        let info = loop {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let n = match (&conn.client).read(&mut self.scratch[..]) {
                Ok(0) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(_) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
            };
            let ConnState::ReadingTlsHello { reader, .. } = &mut conn.state else {
                return;
            };
            if let Some(info) = reader.feed(&self.scratch[..n]) {
                break info;
            }
        };

        let Some(conn) = self.conns.get_mut(&conn_id) else {
            return;
        };
        let ConnState::ReadingTlsHello { dst, reader } = std::mem::replace(
            &mut conn.state,
            ConnState::SendingRefusal {
                queue: WriteQueue::default(),
            },
        ) else {
            return;
        };
        let raw = reader.into_raw();

        let blocked = shared.blocked();
        if info.has_ech && (blocked.is_active() || !shared.metered().is_empty()) {
            shared.refused.fetch_add(1, Ordering::Relaxed);
            self.close_conn(conn_id, Some(shared), true);
            return;
        }
        let Some(host) = info.sni else {
            shared.refused.fetch_add(1, Ordering::Relaxed);
            self.close_conn(conn_id, Some(shared), true);
            return;
        };
        if blocked.rules.is_blocked(&host) {
            self.record_and_refuse_tls(conn_id, &host, &blocked, shared);
            return;
        }
        // TLS requires a valid host name (never a bare IP literal).
        if ip_literal(&host).is_some() || !is_name(&host) {
            shared.refused.fetch_add(1, Ordering::Relaxed);
            self.close_conn(conn_id, Some(shared), true);
            return;
        }
        match shared.names.check_cached(&host, dst.ip()) {
            Some(true) => {
                shared.record_metered_host(&host);
                self.start_upstream_connect(conn_id, dst, raw, None, vec![host], shared, now);
            }
            Some(false) => {
                shared.refused.fetch_add(1, Ordering::Relaxed);
                self.close_conn(conn_id, Some(shared), true);
            }
            None => {
                let Some(conn) = self.conns.get_mut(&conn_id) else {
                    return;
                };
                conn.state = ConnState::ResolvingTlsDns {
                    dst,
                    host: host.clone(),
                    raw,
                };
                if self
                    .set_client_interest(conn_id, libc::EPOLLRDHUP as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                self.lookup.lookup_dns(
                    conn_id,
                    host,
                    dst.ip(),
                    Arc::clone(shared),
                    Arc::clone(&self.lookup_inbox),
                );
            }
        }
    }

    fn read_http_first(&mut self, conn_id: u64, shared: &Arc<Shared>, now: Instant) {
        loop {
            let Some(conn) = self.conns.get(&conn_id) else {
                return;
            };
            if matches!(
                conn.state,
                ConnState::ReadingHttpFirst {
                    dns_pending: true,
                    ..
                }
            ) {
                return;
            }
            let n = match (&conn.client).read(&mut self.scratch[..]) {
                Ok(0) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(_) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
            };
            // Copy slice length and drive gate; scratch is borrowed only inside drive_http_first.
            let chunk = self.scratch[..n].to_vec();
            self.drive_http_first(conn_id, &chunk, None, shared, now);
            if !matches!(
                self.conns.get(&conn_id).map(|c| &c.state),
                Some(ConnState::ReadingHttpFirst {
                    dns_pending: false,
                    ..
                })
            ) {
                return;
            }
        }
    }

    fn drive_http_first(
        &mut self,
        conn_id: u64,
        chunk: &[u8],
        resolved: Option<(&str, bool)>,
        shared: &Arc<Shared>,
        now: Instant,
    ) {
        let (dst, res, blocked, dns_miss, started) = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::ReadingHttpFirst {
                dst,
                gate,
                out,
                dns_pending,
            } = &mut conn.state
            else {
                return;
            };
            *dns_pending = false;
            let route = NonBlockingRoute::new(shared, dst.ip(), resolved);
            let res = gate.feed(chunk, &route, out);
            let dns_miss = route.take_dns_miss();
            let started = gate.started();
            (*dst, res, route.blocked, dns_miss, started)
        };

        match res {
            Ok(()) => {
                if started {
                    let Some(conn) = self.conns.get_mut(&conn_id) else {
                        return;
                    };
                    let ConnState::ReadingHttpFirst { gate, out, .. } = std::mem::replace(
                        &mut conn.state,
                        ConnState::SendingRefusal {
                            queue: WriteQueue::default(),
                        },
                    ) else {
                        return;
                    };
                    let hosts = gate.first_hosts().to_vec();
                    self.start_upstream_connect(conn_id, dst, out, Some(gate), hosts, shared, now);
                } else if self
                    .set_client_interest(conn_id, (libc::EPOLLIN | libc::EPOLLRDHUP) as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            Err(Stop::Invalid) if dns_miss.is_some() => {
                let host = dns_miss.unwrap();
                if let Some(conn) = self.conns.get_mut(&conn_id)
                    && let ConnState::ReadingHttpFirst { dns_pending, .. } = &mut conn.state
                {
                    *dns_pending = true;
                }
                if self
                    .set_client_interest(conn_id, libc::EPOLLRDHUP as u32)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                self.lookup.lookup_dns(
                    conn_id,
                    host,
                    dst.ip(),
                    Arc::clone(shared),
                    Arc::clone(&self.lookup_inbox),
                );
            }
            Err(Stop::Blocked(host)) => {
                let (rule, meta) = match blocked.match_host(&host) {
                    Some(m) => (m.rule, m.meta),
                    None => (host.clone(), None),
                };
                let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                shared.record_blocked_host(&host, &blocked.rules, block_id);
                shared.record_refusal(&host, &rule, meta.clone());
                self.send_http_refusal(conn_id, &host, meta.as_ref(), &blocked.rules, shared, now);
            }
            Err(Stop::Invalid) => {
                shared.refused.fetch_add(1, Ordering::Relaxed);
                self.close_conn(conn_id, Some(shared), true);
            }
        }
    }

    fn touch_activity(
        last_activity: &mut Instant,
        last_meter: &mut Option<Instant>,
        hosts: &[String],
        shared: &Shared,
        now: Instant,
    ) {
        *last_activity = now;
        let should_meter = match *last_meter {
            None => true,
            Some(prev) => {
                now.saturating_duration_since(prev).as_millis() as u64 >= METER_TOUCH_INTERVAL_MS
            }
        };
        if should_meter {
            *last_meter = Some(now);
            shared.record_metered_hosts(hosts);
        }
    }

    fn read_from_client(&mut self, conn_id: u64, shared: &Arc<Shared>, now: Instant) {
        loop {
            let (is_http, max_read) = {
                let Some(conn) = self.conns.get(&conn_id) else {
                    return;
                };
                let ConnState::Relaying {
                    gate,
                    upgrade_probe,
                    dns_pending,
                    to_upstream,
                    client_eof,
                    ..
                } = &conn.state
                else {
                    return;
                };
                if *client_eof || *dns_pending || upgrade_probe.is_some() || to_upstream.is_full() {
                    break;
                }
                let cap = to_upstream.remaining_capacity().min(SCRATCH_SIZE);
                (gate.is_some(), cap)
            };

            let n = {
                let Some(conn) = self.conns.get(&conn_id) else {
                    return;
                };
                match (&conn.client).read(&mut self.scratch[..max_read]) {
                    Ok(0) => {
                        self.on_client_eof(conn_id, shared);
                        return;
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        self.close_conn(conn_id, Some(shared), true);
                        return;
                    }
                }
            };

            if is_http {
                let chunk = self.scratch[..n].to_vec();
                self.drive_http_relay(conn_id, &chunk, None, shared, now);
                if !self.conns.contains_key(&conn_id) {
                    return;
                }
            } else {
                let write_res = {
                    let Some(conn) = self.conns.get_mut(&conn_id) else {
                        return;
                    };
                    let ConnState::Relaying {
                        upstream,
                        hosts,
                        to_upstream,
                        last_activity,
                        last_meter,
                        ..
                    } = &mut conn.state
                    else {
                        return;
                    };
                    Self::touch_activity(last_activity, last_meter, hosts, shared, now);
                    to_upstream.write_or_queue(upstream, &self.scratch[..n], now)
                };
                if write_res.is_err() {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
            }
        }
        if self.conns.contains_key(&conn_id) && self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn drive_http_relay(
        &mut self,
        conn_id: u64,
        chunk: &[u8],
        resolved: Option<(&str, bool)>,
        shared: &Arc<Shared>,
        now: Instant,
    ) {
        self.http_out.clear();
        let (dst_ip, res, blocked, dns_miss, write_err) = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                upstream,
                dst_ip,
                hosts,
                gate,
                dns_pending,
                to_upstream,
                last_activity,
                last_meter,
                ..
            } = &mut conn.state
            else {
                return;
            };
            *dns_pending = false;
            Self::touch_activity(last_activity, last_meter, hosts, shared, now);
            let Some(gate) = gate.as_mut() else {
                return;
            };
            let route = NonBlockingRoute::new(shared, *dst_ip, resolved);
            let res = gate.feed(chunk, &route, &mut self.http_out);
            let dns_miss = route.take_dns_miss();
            let write_err = if !self.http_out.is_empty() {
                to_upstream
                    .write_or_queue(upstream, &self.http_out, now)
                    .is_err()
            } else {
                false
            };
            (*dst_ip, res, route.blocked, dns_miss, write_err)
        };

        if write_err {
            self.close_conn(conn_id, Some(shared), true);
            return;
        }

        match res {
            Ok(()) => {
                if self.update_relay_interests(conn_id).is_err() {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            Err(Stop::Invalid) if dns_miss.is_some() => {
                let host = dns_miss.unwrap();
                if let Some(conn) = self.conns.get_mut(&conn_id)
                    && let ConnState::Relaying { dns_pending, .. } = &mut conn.state
                {
                    *dns_pending = true;
                }
                if self.update_relay_interests(conn_id).is_err() {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                self.lookup.lookup_dns(
                    conn_id,
                    host,
                    dst_ip,
                    Arc::clone(shared),
                    Arc::clone(&self.lookup_inbox),
                );
            }
            Err(Stop::Blocked(host)) => {
                shared.refused.fetch_add(1, Ordering::Relaxed);
                let (rule, meta) = match blocked.match_host(&host) {
                    Some(m) => (m.rule, m.meta),
                    None => (host.clone(), None),
                };
                let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                shared.record_blocked_host(&host, &blocked.rules, block_id);
                shared.record_refusal(&host, &rule, meta);
                self.close_conn(conn_id, Some(shared), true);
            }
            Err(Stop::Invalid) => {
                self.close_conn(conn_id, Some(shared), true);
            }
        }
    }

    fn drive_http_upgrade_answered(
        &mut self,
        conn_id: u64,
        switched: bool,
        shared: &Arc<Shared>,
        now: Instant,
    ) {
        self.http_out.clear();
        let (dst_ip, res, blocked, dns_miss, write_err) = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                upstream,
                dst_ip,
                gate,
                to_upstream,
                ..
            } = &mut conn.state
            else {
                return;
            };
            let Some(gate) = gate.as_mut() else {
                return;
            };
            let route = NonBlockingRoute::new(shared, *dst_ip, None);
            let res = gate.upgrade_answered(switched, &route, &mut self.http_out);
            let dns_miss = route.take_dns_miss();
            let write_err = if !self.http_out.is_empty() {
                to_upstream
                    .write_or_queue(upstream, &self.http_out, now)
                    .is_err()
            } else {
                false
            };
            (*dst_ip, res, route.blocked, dns_miss, write_err)
        };

        if write_err {
            self.close_conn(conn_id, Some(shared), true);
            return;
        }

        match res {
            Ok(()) => {
                if self.update_relay_interests(conn_id).is_err() {
                    self.close_conn(conn_id, Some(shared), true);
                }
            }
            Err(Stop::Invalid) if dns_miss.is_some() => {
                let host = dns_miss.unwrap();
                if let Some(conn) = self.conns.get_mut(&conn_id)
                    && let ConnState::Relaying { dns_pending, .. } = &mut conn.state
                {
                    *dns_pending = true;
                }
                if self.update_relay_interests(conn_id).is_err() {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                self.lookup.lookup_dns(
                    conn_id,
                    host,
                    dst_ip,
                    Arc::clone(shared),
                    Arc::clone(&self.lookup_inbox),
                );
            }
            Err(Stop::Blocked(host)) => {
                shared.refused.fetch_add(1, Ordering::Relaxed);
                let (rule, meta) = match blocked.match_host(&host) {
                    Some(m) => (m.rule, m.meta),
                    None => (host.clone(), None),
                };
                let block_id = meta.as_ref().map(|m| m.block_id.as_str());
                shared.record_blocked_host(&host, &blocked.rules, block_id);
                shared.record_refusal(&host, &rule, meta);
                self.close_conn(conn_id, Some(shared), true);
            }
            Err(Stop::Invalid) => {
                self.close_conn(conn_id, Some(shared), true);
            }
        }
    }

    fn read_from_upstream(&mut self, conn_id: u64, shared: &Arc<Shared>, now: Instant) {
        loop {
            let max_read = {
                let Some(conn) = self.conns.get(&conn_id) else {
                    return;
                };
                let ConnState::Relaying {
                    to_client,
                    upstream_eof,
                    ..
                } = &conn.state
                else {
                    return;
                };
                if *upstream_eof || to_client.is_full() {
                    break;
                }
                to_client.remaining_capacity().min(SCRATCH_SIZE)
            };

            let n = {
                let Some(conn) = self.conns.get(&conn_id) else {
                    return;
                };
                let ConnState::Relaying { upstream, .. } = &conn.state else {
                    return;
                };
                match (&*upstream).read(&mut self.scratch[..max_read]) {
                    Ok(0) => {
                        self.on_upstream_eof(conn_id, shared);
                        return;
                    }
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        self.close_conn(conn_id, Some(shared), true);
                        return;
                    }
                }
            };

            let upgrade_decision = {
                let Some(conn) = self.conns.get_mut(&conn_id) else {
                    return;
                };
                let ConnState::Relaying {
                    hosts,
                    upgrade_probe,
                    to_client,
                    last_activity,
                    last_meter,
                    ..
                } = &mut conn.state
                else {
                    return;
                };
                Self::touch_activity(last_activity, last_meter, hosts, shared, now);
                let mut decision = None;
                if let Some(probe) = upgrade_probe {
                    probe.extend_from_slice(&self.scratch[..n.min(16)]);
                    if probe.len() >= 12 {
                        decision = Some(
                            probe.starts_with(b"HTTP/1.1 101")
                                || probe.starts_with(b"HTTP/1.0 101"),
                        );
                        *upgrade_probe = None;
                    }
                }
                if to_client
                    .write_or_queue(&conn.client, &self.scratch[..n], now)
                    .is_err()
                {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
                decision
            };

            if let Some(switched) = upgrade_decision {
                self.drive_http_upgrade_answered(conn_id, switched, shared, now);
                if !self.conns.contains_key(&conn_id) {
                    return;
                }
            }
        }
        if self.conns.contains_key(&conn_id) && self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn flush_to_upstream(&mut self, conn_id: u64, shared: &Shared, now: Instant) {
        let should_close = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                upstream,
                hosts,
                to_upstream,
                to_client,
                client_eof,
                upstream_eof,
                upstream_shutdown_wr,
                last_activity,
                last_meter,
                ..
            } = &mut conn.state
            else {
                return;
            };
            match to_upstream.flush(upstream, now) {
                Ok(written) => {
                    if written > 0 {
                        Self::touch_activity(last_activity, last_meter, hosts, shared, now);
                    }
                    if *client_eof && to_upstream.is_empty() && !*upstream_shutdown_wr {
                        let _ = upstream.shutdown(Shutdown::Write);
                        *upstream_shutdown_wr = true;
                    }
                    *client_eof && *upstream_eof && to_upstream.is_empty() && to_client.is_empty()
                }
                Err(_) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
            }
        };
        if should_close {
            self.close_conn(conn_id, Some(shared), false);
        } else if self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn flush_to_client(&mut self, conn_id: u64, shared: &Shared, now: Instant) {
        let should_close = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                hosts,
                to_upstream,
                to_client,
                client_eof,
                upstream_eof,
                client_shutdown_wr,
                last_activity,
                last_meter,
                ..
            } = &mut conn.state
            else {
                return;
            };
            match to_client.flush(&conn.client, now) {
                Ok(written) => {
                    if written > 0 {
                        Self::touch_activity(last_activity, last_meter, hosts, shared, now);
                    }
                    if *upstream_eof && to_client.is_empty() && !*client_shutdown_wr {
                        let _ = conn.client.shutdown(Shutdown::Write);
                        *client_shutdown_wr = true;
                    }
                    *client_eof && *upstream_eof && to_upstream.is_empty() && to_client.is_empty()
                }
                Err(_) => {
                    self.close_conn(conn_id, Some(shared), true);
                    return;
                }
            }
        };
        if should_close {
            self.close_conn(conn_id, Some(shared), false);
        } else if self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn on_client_eof(&mut self, conn_id: u64, shared: &Shared) {
        let should_close = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                upstream,
                to_upstream,
                to_client,
                client_eof,
                upstream_eof,
                upstream_shutdown_wr,
                ..
            } = &mut conn.state
            else {
                return;
            };
            *client_eof = true;
            if to_upstream.is_empty() && !*upstream_shutdown_wr {
                let _ = upstream.shutdown(Shutdown::Write);
                *upstream_shutdown_wr = true;
            }
            *upstream_eof && to_upstream.is_empty() && to_client.is_empty()
        };
        if should_close {
            self.close_conn(conn_id, Some(shared), false);
        } else if self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }

    fn on_upstream_eof(&mut self, conn_id: u64, shared: &Shared) {
        let (abort, should_close) = {
            let Some(conn) = self.conns.get_mut(&conn_id) else {
                return;
            };
            let ConnState::Relaying {
                upgrade_probe,
                to_upstream,
                to_client,
                client_eof,
                upstream_eof,
                client_shutdown_wr,
                ..
            } = &mut conn.state
            else {
                return;
            };
            // Upstream closed before answering an in-flight WebSocket upgrade.
            if upgrade_probe.is_some() {
                (true, true)
            } else {
                *upstream_eof = true;
                if to_client.is_empty() && !*client_shutdown_wr {
                    let _ = conn.client.shutdown(Shutdown::Write);
                    *client_shutdown_wr = true;
                }
                (
                    false,
                    *client_eof && to_upstream.is_empty() && to_client.is_empty(),
                )
            }
        };
        if should_close {
            self.close_conn(conn_id, Some(shared), abort);
        } else if self.update_relay_interests(conn_id).is_err() {
            self.close_conn(conn_id, Some(shared), true);
        }
    }
}

/// Start the fixed-size `epoll` reactor pool and bounded lookup worker pool
/// for [`super::Proxy::start`].
pub(super) fn start_pool(
    listeners: Vec<(TcpListener, Kind)>,
    shared: &Arc<Shared>,
) -> io::Result<()> {
    let reactor_count =
        std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, MAX_REACTORS));
    let lookup = Arc::new(LookupPool::new(LOOKUP_WORKERS));
    shared.set_lookup_pool(Arc::clone(&lookup));

    let mut handles = Vec::with_capacity(reactor_count.saturating_sub(1));
    let mut reactors = Vec::with_capacity(reactor_count);

    // Build worker reactors 1..reactor_count first so reactor 0 can dispatch to them.
    for _ in 1..reactor_count {
        let wake = Arc::new(EventFd::new()?);
        let incoming = Arc::new(Mutex::new(VecDeque::new()));
        shared.register_reactor(Arc::clone(&wake));
        handles.push(ReactorHandle {
            incoming: Arc::clone(&incoming),
            wake: Arc::clone(&wake),
        });
        let reactor = Reactor::new(
            shared,
            Arc::clone(&lookup),
            wake,
            incoming,
            Vec::new(),
            Vec::new(),
            ReactorTimeouts::default(),
            false,
        )?;
        reactors.push(reactor);
    }

    // Reactor 0 owns the non-blocking TcpListeners and round-robins accepted connections.
    let wake0 = Arc::new(EventFd::new()?);
    let incoming0 = Arc::new(Mutex::new(VecDeque::new()));
    shared.register_reactor(Arc::clone(&wake0));
    let reactor0 = Reactor::new(
        shared,
        lookup,
        wake0,
        incoming0,
        listeners,
        handles,
        ReactorTimeouts::default(),
        false,
    )?;

    std::thread::Builder::new()
        .name("proxy-reactor-0".into())
        .spawn(move || reactor0.run())?;
    for (i, reactor) in reactors.into_iter().enumerate() {
        std::thread::Builder::new()
            .name(format!("proxy-reactor-{}", i + 1))
            .spawn(move || reactor.run())?;
    }
    Ok(())
}

/// Drive a single connection to completion on a dedicated `epoll` reactor
/// registered with `shared` (used by existing unit tests for `handle` and `relay`).
#[cfg(test)]
pub(super) fn run_single(
    shared: &Arc<Shared>,
    incoming: IncomingConn,
    timeouts: ReactorTimeouts,
) -> io::Result<()> {
    let lookup = Arc::new(LookupPool::new(1));
    let wake = Arc::new(EventFd::new()?);
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    shared.register_reactor(Arc::clone(&wake));
    let mut reactor = Reactor::new(
        shared,
        lookup,
        wake,
        queue,
        Vec::new(),
        Vec::new(),
        timeouts,
        true,
    )?;
    reactor.accept_incoming(incoming, shared, Instant::now());
    reactor.run();
    Ok(())
}

/// Multi-connection test reactor pool (used by concurrency, backpressure, and
/// benchmark tests).
#[cfg(test)]
pub(super) struct TestReactorPool {
    handles: Vec<ReactorHandle>,
    rr: AtomicUsize,
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl TestReactorPool {
    pub(super) fn start(
        shared: Arc<Shared>,
        reactor_count: usize,
        timeouts: ReactorTimeouts,
    ) -> io::Result<Self> {
        let count = reactor_count.clamp(1, MAX_REACTORS);
        let lookup = Arc::new(LookupPool::new(LOOKUP_WORKERS));
        shared.set_lookup_pool(Arc::clone(&lookup));
        let mut handles = Vec::with_capacity(count);
        let mut threads = Vec::with_capacity(count);
        for i in 0..count {
            let wake = Arc::new(EventFd::new()?);
            let incoming = Arc::new(Mutex::new(VecDeque::new()));
            shared.register_reactor(Arc::clone(&wake));
            handles.push(ReactorHandle {
                incoming: Arc::clone(&incoming),
                wake: Arc::clone(&wake),
            });
            let reactor = Reactor::new(
                &shared,
                Arc::clone(&lookup),
                wake,
                incoming,
                Vec::new(),
                Vec::new(),
                timeouts,
                false,
            )?;
            let handle = std::thread::Builder::new()
                .name(format!("test-reactor-{i}"))
                .spawn(move || reactor.run())?;
            threads.push(handle);
        }
        Ok(Self {
            handles,
            rr: AtomicUsize::new(0),
            shared,
            threads,
        })
    }

    pub(super) fn submit(&self, conn: IncomingConn) {
        let idx = self.rr.fetch_add(1, Ordering::Relaxed) % self.handles.len();
        self.handles[idx].submit(conn);
    }

    pub(super) fn shutdown(mut self) {
        self.shared.shutdown();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
impl Drop for TestReactorPool {
    fn drop(&mut self) {
        self.shared.shutdown();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
