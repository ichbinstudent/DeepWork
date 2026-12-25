//! Event-driven Linux `epoll` reactor and non-blocking connection state machine.
//!
//! A fixed pool of 1 to 4 threads relays all connections. Each has one read
//! buffer, write queues that take memory only while a peer is slow, a heap of
//! deadlines, and an `eventfd` that wakes it for jobs and new rules.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deepwork_core::Held;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use super::super::epoll::{Epoll, EventFd};
use super::lookup::{LOOKUP_WORKERS, LookupPool};
use super::sites::{ip_literal, is_name, local_network};
use super::{
    BlockedState, HANDSHAKE, IDLE, Kind, MARK, METER_TOUCH_INTERVAL, Shared, Slot, original_dst,
    owner,
};
use crate::webfilter::{BlockMeta, ClientHelloReader, HttpGate, Sites, Stop, block_response};

/// Upper bound on reactor threads per [`super::Proxy`].
const MAX_REACTORS: usize = 4;
/// Size of a reactor's read buffer.
const READ_BUF: usize = 16 * 1024;
/// Maximum buffered write bytes per direction before applying backpressure.
const MAX_WRITE_BUF: usize = 32 * 1024;
/// Pause after `accept()` hits a transient resource limit (`EMFILE`/`ENOMEM`).
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);
/// Number of `epoll_event` slots drained per `epoll_wait` syscall.
const EPOLL_BATCH: usize = 128;

const TAG_WAKE: u64 = 0;
const TAG_LISTENER: u64 = 1;
const TAG_CLIENT: u64 = 2;
const TAG_UPSTREAM: u64 = 3;

const IN: u32 = libc::EPOLLIN as u32;
const OUT: u32 = libc::EPOLLOUT as u32;
const ERR: u32 = libc::EPOLLERR as u32;
const HUP: u32 = libc::EPOLLHUP as u32;
const RDHUP: u32 = libc::EPOLLRDHUP as u32;
/// Wait for data or its end.
const READ: u32 = IN | RDHUP;

/// Read what `stream` has: `None` if that is nothing yet, 0 at its end.
fn read_some(mut stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
    loop {
        match stream.read(buf) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(None),
            result => return result.map(Some),
        }
    }
}

/// Write as much of `data` as `stream` takes now.
fn write_some(mut stream: &TcpStream, data: &[u8]) -> io::Result<usize> {
    let mut written = 0;
    while written < data.len() {
        match stream.write(&data[written..]) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => written += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        }
    }
    Ok(written)
}

/// What a slow peer hasn't taken yet: no memory while there is nothing.
#[derive(Default)]
struct WriteQueue {
    buf: Vec<u8>,
    pos: usize,
    stalled_since: Option<Instant>,
}

impl WriteQueue {
    fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn room(&self) -> usize {
        MAX_WRITE_BUF.saturating_sub(self.buf.len() - self.pos)
    }

    /// Write `data`, and keep what `stream` doesn't take now.
    fn write(&mut self, stream: &TcpStream, data: &[u8], now: Instant) -> io::Result<()> {
        let written = if self.is_empty() {
            write_some(stream, data)?
        } else {
            0
        };
        if written < data.len() {
            self.stalled_since.get_or_insert(now);
            self.buf.drain(..self.pos);
            self.pos = 0;
            self.buf.extend_from_slice(&data[written..]);
            self.flush(stream, now)?;
        }
        Ok(())
    }

    fn flush(&mut self, stream: &TcpStream, now: Instant) -> io::Result<usize> {
        let written = write_some(stream, &self.buf[self.pos..])?;
        self.pos += written;
        if self.is_empty() {
            *self = Self::default();
        } else if written > 0 {
            self.stalled_since = Some(now);
        }
        Ok(written)
    }
}

/// Answers `HttpGate` without waiting for DNS: an address that isn't known yet
/// ends up in `unknown`, for the [`LookupPool`].
struct Route<'a> {
    shared: &'a Shared,
    blocked: Arc<BlockedState>,
    dst: IpAddr,
    known: Option<(&'a str, bool)>,
    unknown: RefCell<Option<String>>,
}

impl<'a> Route<'a> {
    fn new(shared: &'a Shared, dst: IpAddr, known: Option<(&'a str, bool)>) -> Self {
        let (blocked, unknown) = (shared.blocked(), RefCell::default());
        Self {
            shared,
            blocked,
            dst,
            known,
            unknown,
        }
    }
}

impl Sites for Route<'_> {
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
        let known = self.known.filter(|(name, _)| *name == host);
        let allowed = known.map(|(_, allowed)| allowed);
        allowed
            .or_else(|| self.shared.names.check_cached(host, self.dst))
            .unwrap_or_else(|| {
                *self.unknown.borrow_mut() = Some(host.to_string());
                false
            })
    }

    fn observed(&self, host: &str) {
        self.shared.record_metered(&[host], Instant::now());
    }
}

/// Start a non-blocking outgoing TCP connection with `SO_MARK = MARK` and
/// `TCP_NODELAY`. Returns `(stream, connected_immediately)`.
fn connect_marked(dst: SocketAddr) -> io::Result<(TcpStream, bool)> {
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
    let _ = stream.set_nodelay(true);
    Ok((stream, connected))
}

#[derive(Clone, Copy)]
pub(super) struct Timeouts {
    pub(super) handshake: Duration,
    pub(super) idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            handshake: HANDSHAKE,
            idle: IDLE,
        }
    }
}

type Job = Box<dyn FnOnce(&mut Reactor, Cx) + Send>;

/// Hands a reactor jobs from other threads, and wakes it for them.
pub(super) struct Inbox {
    jobs: Mutex<Vec<Job>>,
    wake: Arc<EventFd>,
}

impl Inbox {
    pub(super) fn send(&self, job: impl FnOnce(&mut Reactor, Cx) + Send + 'static) {
        self.jobs.lock().held().push(Box::new(job));
        self.wake.notify();
    }
}

/// What handling an event takes, besides the connection.
#[derive(Clone, Copy)]
pub(super) struct Cx<'a> {
    shared: &'a Arc<Shared>,
    now: Instant,
}

impl Cx<'_> {
    /// Refuse a connection that doesn't say where it goes, or not credibly.
    fn refuse(self) -> Step {
        self.shared.refused.fetch_add(1, Ordering::Relaxed);
        Err(Close::Abort)
    }

    /// Count and remember a refused connection to a blocked site.
    fn refuse_site(self, host: &str, blocked: &BlockedState) -> Option<BlockMeta> {
        let (rule, meta) = match blocked.match_host(host) {
            Some(found) => (found.rule, found.meta),
            None => (host.to_string(), None),
        };
        let block_id = meta.as_ref().map(|m| m.block_id.as_str());
        self.shared
            .record_blocked_host(host, &blocked.rules, block_id);
        self.shared.record_refusal(host, &rule, meta.clone());
        self.shared.refused.fetch_add(1, Ordering::Relaxed);
        meta
    }
}

/// Why a connection ends.
enum Close {
    /// Hang up at once: refused, broken or too slow.
    Abort,
    /// Both sides have sent everything.
    Finished,
}

impl From<io::Error> for Close {
    fn from(_: io::Error) -> Self {
        Close::Abort
    }
}

/// Handling an event: `Err` closes the connection.
type Step = Result<(), Close>;

/// A socket and the events it waits for.
struct Watched {
    stream: TcpStream,
    token: u64,
    events: Option<u32>,
}

impl Watched {
    fn new(stream: TcpStream, tag: u64, conn_id: u64) -> Self {
        Self {
            stream,
            token: (conn_id << 2) | tag,
            events: None,
        }
    }

    fn watch(&mut self, epoll: &Epoll, events: u32) -> Step {
        let fd = self.stream.as_raw_fd();
        match self.events.replace(events) {
            None => epoll.add(fd, events, self.token)?,
            Some(old) if old != events => epoll.modify(fd, events, self.token)?,
            Some(_) => {}
        }
        Ok(())
    }

    fn close(&self, epoll: &Epoll, abort: bool) {
        if self.events.is_some() {
            epoll.delete(self.stream.as_raw_fd());
        }
        if abort {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}

enum State {
    /// Waiting for the [`owner`] of the connection.
    Owner(Kind),
    /// Reading a TLS ClientHello.
    TlsHello(ClientHelloReader),
    /// Waiting for the addresses of the TLS server name.
    TlsDns { host: String, raw: Vec<u8> },
    /// Reading the first plain-HTTP request, which goes to `out`.
    HttpFirst {
        gate: Box<HttpGate>,
        out: Vec<u8>,
        dns_pending: bool,
    },
    /// Sending a page that says why, then closing.
    Refusing(WriteQueue),
    /// Waiting for the server.
    Connecting(Connecting),
    /// Passing on what both sides send.
    Relaying(Box<Relay>),
}

struct Connecting {
    upstream: Watched,
    /// What the client sent so far.
    first: Vec<u8>,
    gate: Option<Box<HttpGate>>,
    hosts: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Client,
    Upstream,
}

/// Data from one side to the other.
#[derive(Default)]
struct Flow {
    queue: WriteQueue,
    /// The sender is done.
    eof: bool,
    /// The receiver was told so.
    shut: bool,
}

struct Relay {
    conn_id: u64,
    upstream: Watched,
    dst: IpAddr,
    hosts: Vec<String>,
    gate: Option<Box<HttpGate>>,
    /// The start of the server's answer to a WebSocket upgrade.
    upgrade_probe: Option<Vec<u8>>,
    dns_pending: bool,
    from_client: Flow,
    from_upstream: Flow,
    last_activity: Instant,
    last_meter: Option<Instant>,
}

impl Relay {
    /// The data from `side`, where it comes from and where it goes.
    fn flow<'a>(
        &'a mut self,
        client: &'a Watched,
        side: Side,
    ) -> (&'a mut Flow, &'a TcpStream, &'a TcpStream) {
        match side {
            Side::Client => (&mut self.from_client, &client.stream, &self.upstream.stream),
            Side::Upstream => (
                &mut self.from_upstream,
                &self.upstream.stream,
                &client.stream,
            ),
        }
    }

    fn touch(&mut self, cx: Cx) {
        self.last_activity = cx.now;
        let since = |at| cx.now.saturating_duration_since(at);
        if self
            .last_meter
            .is_none_or(|at| since(at) >= METER_TOUCH_INTERVAL)
        {
            self.last_meter = Some(cx.now);
            cx.shared.record_metered(&self.hosts, cx.now);
        }
    }

    /// Whether the server accepted the upgrade, once its answer shows it.
    fn upgrade_answer(&mut self, data: &[u8]) -> Option<bool> {
        let probe = self.upgrade_probe.as_mut()?;
        probe.extend_from_slice(&data[..data.len().min(16)]);
        if probe.len() < 12 {
            return None;
        }
        let probe = self.upgrade_probe.take()?;
        Some(probe.starts_with(b"HTTP/1.1 101") || probe.starts_with(b"HTTP/1.0 101"))
    }
}

struct Conn {
    id: u64,
    client: Watched,
    dst: SocketAddr,
    slot: Option<Slot>,
    deadline: Instant,
    /// Tells the current deadline's timer from outdated ones.
    timer: u64,
    state: State,
}

impl Conn {
    /// When the connection ends if nothing happens.
    fn due(&self, idle: Duration) -> Instant {
        let State::Relaying(relay) = &self.state else {
            return self.deadline;
        };
        let stalls = [&relay.from_client, &relay.from_upstream].map(|f| f.queue.stalled_since);
        stalls
            .into_iter()
            .flatten()
            .fold(relay.last_activity, Instant::min)
            + idle
    }

    fn hosts(&self) -> &[String] {
        match &self.state {
            State::Relaying(relay) => &relay.hosts,
            State::Connecting(next) => &next.hosts,
            State::TlsDns { host, .. } => std::slice::from_ref(host),
            _ => &[],
        }
    }
}

pub(super) struct Reactor {
    epoll: Epoll,
    inbox: Arc<Inbox>,
    shared: Weak<Shared>,
    lookup: Arc<LookupPool>,
    listeners: Vec<(TcpListener, Kind)>,
    /// Set while the listeners are paused.
    accept_resume_at: Option<Instant>,
    /// The other reactors, for a share of the accepted connections.
    others: Vec<Arc<Inbox>>,
    accepted: usize,
    conns: HashMap<u64, Conn>,
    last_conn_id: u64,
    /// Deadline, connection and [`Conn::timer`].
    timers: BinaryHeap<Reverse<(Instant, u64, u64)>>,
    seen_blocked_gen: u64,
    timeouts: Timeouts,
    exit_when_empty: bool,
}

impl Reactor {
    fn new(shared: &Arc<Shared>, lookup: &Arc<LookupPool>, timeouts: Timeouts) -> io::Result<Self> {
        let epoll = Epoll::new()?;
        let wake = Arc::new(EventFd::new()?);
        epoll.add(wake.as_raw_fd(), IN, TAG_WAKE)?;
        shared.register_reactor(wake.clone());
        Ok(Self {
            epoll,
            inbox: Arc::new(Inbox {
                jobs: Mutex::default(),
                wake,
            }),
            shared: Arc::downgrade(shared),
            lookup: lookup.clone(),
            listeners: vec![],
            accept_resume_at: None,
            others: vec![],
            accepted: 0,
            conns: HashMap::new(),
            last_conn_id: 0,
            timers: BinaryHeap::new(),
            seen_blocked_gen: shared.blocked_gen(),
            timeouts,
            exit_when_empty: false,
        })
    }

    fn live(&self) -> Option<Arc<Shared>> {
        self.shared.upgrade().filter(|shared| !shared.is_shutdown())
    }

    fn run(mut self) {
        let mut events = vec![libc::epoll_event { events: 0, u64: 0 }; EPOLL_BATCH];
        let mut buf = vec![0; READ_BUF];
        while let Some(timeout) = self.prepare_wait() {
            let Ok(n) = self.epoll.wait(&mut events, timeout) else {
                break;
            };
            let Some(shared) = self.live() else { break };
            let cx = Cx {
                shared: &shared,
                now: Instant::now(),
            };
            for event in &events[..n] {
                let (id, mask) = (event.u64 >> 2, event.events);
                match event.u64 & 3 {
                    TAG_WAKE => self.wake_up(cx),
                    TAG_LISTENER => self.accept(id as usize, cx),
                    tag => self.step(id, cx, |r, conn| match tag {
                        TAG_CLIENT => r.client_event(conn, mask, &mut buf, cx),
                        _ => r.upstream_event(conn, mask, &mut buf, cx),
                    }),
                }
            }
        }
        let shared = self.shared.upgrade();
        for (_, conn) in std::mem::take(&mut self.conns) {
            self.close(conn, shared.as_deref(), true);
        }
        if let Some(shared) = shared {
            shared.unregister_reactor(&self.inbox.wake);
        }
    }

    /// Do what is due, and return how long to wait for events: `None` to stop.
    fn prepare_wait(&mut self) -> Option<i32> {
        let shared = self.live()?;
        let cx = Cx {
            shared: &shared,
            now: Instant::now(),
        };
        if self.accept_resume_at.is_some_and(|at| at <= cx.now) {
            self.accept_resume_at = None;
            self.watch_listeners(IN);
        }
        self.expire_timers(cx);
        if self.exit_when_empty && self.conns.is_empty() && self.inbox.jobs.lock().held().is_empty()
        {
            return None;
        }
        let timer = self.timers.peek().map(|Reverse((at, ..))| *at);
        Some(match timer.into_iter().chain(self.accept_resume_at).min() {
            None => -1,
            Some(at) if at <= cx.now => 0,
            Some(at) => (at - cx.now).as_millis().clamp(1, i32::MAX as u128) as i32,
        })
    }

    fn set_timer(&mut self, conn: &mut Conn, deadline: Instant) {
        conn.deadline = deadline;
        conn.timer += 1;
        self.timers.push(Reverse((deadline, conn.id, conn.timer)));
    }

    fn expire_timers(&mut self, cx: Cx) {
        while let Some(&Reverse((at, id, timer))) = self.timers.peek() {
            let current = self.conns.get(&id).is_some_and(|conn| conn.timer == timer);
            if current && at > cx.now {
                break;
            }
            self.timers.pop();
            if current {
                self.step(id, cx, |r, conn| {
                    let due = conn.due(r.timeouts.idle);
                    if due <= cx.now {
                        return Err(Close::Abort);
                    }
                    r.set_timer(conn, due);
                    Ok(())
                });
            }
        }
    }

    /// Give a connection its next step, and close it if that fails.
    fn step(&mut self, id: u64, cx: Cx, step: impl FnOnce(&mut Self, &mut Conn) -> Step) {
        let Some(mut conn) = self.conns.remove(&id) else {
            return;
        };
        match step(self, &mut conn) {
            Ok(()) => drop(self.conns.insert(id, conn)),
            Err(close) => self.close(conn, Some(cx.shared), matches!(close, Close::Abort)),
        }
    }

    fn close(&self, conn: Conn, shared: Option<&Shared>, abort: bool) {
        conn.client.close(&self.epoll, abort);
        match &conn.state {
            State::Connecting(next) => next.upstream.close(&self.epoll, abort),
            State::Relaying(relay) => {
                relay.upstream.close(&self.epoll, abort);
                if let Some(shared) = shared {
                    shared.active_relays.fetch_sub(1, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }

    fn wake_up(&mut self, cx: Cx) {
        self.inbox.wake.drain();
        let jobs = std::mem::take(&mut *self.inbox.jobs.lock().held());
        for job in jobs {
            job(self, cx);
        }
        let blocked_gen = cx.shared.blocked_gen();
        if blocked_gen != self.seen_blocked_gen {
            self.seen_blocked_gen = blocked_gen;
            let blocked = cx.shared.blocked();
            let conns = self.conns.values().filter(|conn| blocked.any(conn.hosts()));
            for id in conns.map(|conn| conn.id).collect::<Vec<_>>() {
                self.step(id, cx, |_, _| Err(Close::Abort));
            }
        }
    }

    fn listen(
        &mut self,
        listeners: Vec<(TcpListener, Kind)>,
        others: &[Arc<Inbox>],
    ) -> io::Result<()> {
        self.others = others.to_vec();
        for (idx, (listener, kind)) in listeners.into_iter().enumerate() {
            listener.set_nonblocking(true)?;
            self.epoll
                .add(listener.as_raw_fd(), IN, ((idx as u64) << 2) | TAG_LISTENER)?;
            self.listeners.push((listener, kind));
        }
        Ok(())
    }

    fn watch_listeners(&self, events: u32) {
        for (idx, (listener, _)) in self.listeners.iter().enumerate() {
            let token = ((idx as u64) << 2) | TAG_LISTENER;
            let _ = self.epoll.modify(listener.as_raw_fd(), events, token);
        }
    }

    fn accept(&mut self, idx: usize, cx: Cx) {
        loop {
            let (listener, kind) = &self.listeners[idx];
            let kind = *kind;
            match listener.accept() {
                Ok((client, _)) => {
                    let Ok(dst) = original_dst(&client) else {
                        continue;
                    };
                    let Some(slot) = Slot::take_global(cx.shared) else {
                        cx.shared.warn_busy();
                        continue;
                    };
                    self.accepted += 1;
                    match self.accepted % (self.others.len() + 1) {
                        0 => self.admit(client, kind, dst, slot, cx),
                        i => self.others[i - 1]
                            .send(move |r, cx| r.admit(client, kind, dst, slot, cx)),
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    // Out of files or memory: pause briefly without stalling active relays.
                    self.accept_resume_at = Some(cx.now + ACCEPT_BACKOFF);
                    return self.watch_listeners(0);
                }
            }
        }
    }

    /// Take over a connection, unless it goes to the filter itself.
    fn add(
        &mut self,
        client: TcpStream,
        dst: SocketAddr,
        slot: Option<Slot>,
        state: State,
        cx: Cx,
    ) -> Option<u64> {
        if dst.ip().is_loopback() && cx.shared.ports.contains(&dst.port()) {
            return None;
        }
        client.set_nonblocking(true).ok()?;
        let _ = client.set_nodelay(true);
        self.last_conn_id += 1;
        let id = self.last_conn_id;
        let client = Watched::new(client, TAG_CLIENT, id);
        let mut conn = Conn {
            id,
            client,
            dst,
            slot,
            deadline: cx.now,
            timer: 0,
            state,
        };
        self.set_timer(&mut conn, cx.now + self.timeouts.handshake);
        self.conns.insert(id, conn);
        Some(id)
    }

    fn admit(&mut self, client: TcpStream, kind: Kind, dst: SocketAddr, slot: Slot, cx: Cx) {
        let Ok(peer) = client.peer_addr() else { return };
        let Some(id) = self.add(client, dst, Some(slot), State::Owner(kind), cx) else {
            return;
        };
        let inbox = self.inbox.clone();
        self.lookup.submit(move || {
            let uid = owner::owner(peer, dst);
            inbox.send(move |r, cx| r.step(id, cx, |r, conn| r.owner_found(conn, uid, cx)));
        });
    }

    fn owner_found(&mut self, conn: &mut Conn, uid: Option<u32>, cx: Cx) -> Step {
        let uid = uid.ok_or(Close::Abort)?;
        if let Some(slot) = &mut conn.slot
            && !slot.assign_user(uid)
        {
            cx.shared.warn_busy();
            return Err(Close::Abort);
        }
        cx.shared.busy_warned.store(false, Ordering::Relaxed);
        self.start_reading(conn)
    }

    fn start_reading(&mut self, conn: &mut Conn) -> Step {
        conn.state = match conn.state {
            State::Owner(Kind::Tls) => State::TlsHello(ClientHelloReader::default()),
            _ => State::HttpFirst {
                gate: Box::default(),
                out: vec![],
                dns_pending: false,
            },
        };
        conn.client.watch(&self.epoll, READ)
    }

    /// Find out on another thread whether `host` leads to `dst`.
    fn resolve(&self, id: u64, dst: IpAddr, host: String, cx: Cx) {
        let (inbox, shared) = (self.inbox.clone(), cx.shared.clone());
        self.lookup.submit(move || {
            if !shared.is_shutdown() {
                let allowed = shared.names.has(&host, dst);
                inbox.send(move |r, cx| {
                    r.step(id, cx, |r, conn| r.resolved(conn, &host, allowed, cx));
                });
            }
        });
    }

    fn resolved(&mut self, conn: &mut Conn, host: &str, allowed: bool, cx: Cx) -> Step {
        let known = Some((host, allowed));
        match &mut conn.state {
            State::TlsDns { raw, .. } => {
                let raw = std::mem::take(raw);
                let blocked = cx.shared.blocked();
                if blocked.rules.is_blocked(host) {
                    cx.refuse_site(host, &blocked);
                    return Err(Close::Abort);
                }
                self.tls_resolved(conn, host.to_string(), raw, allowed, cx)
            }
            State::HttpFirst {
                dns_pending: true, ..
            } => self.feed_first(conn, &[], known, cx),
            State::Relaying(relay) if relay.dns_pending => {
                self.feed_relay(relay, known, cx, |gate, route, out| {
                    gate.feed(&[], route, out)
                })?;
                self.settle(&mut conn.client, relay)
            }
            _ => Ok(()),
        }
    }

    fn client_event(&mut self, conn: &mut Conn, mask: u32, buf: &mut [u8], cx: Cx) -> Step {
        let broken = mask & (ERR | HUP) != 0;
        match &mut conn.state {
            State::Owner(_) => Ok(()),
            State::TlsHello(_) => self.read_tls_hello(conn, buf, cx),
            State::HttpFirst { .. } => self.read_http_first(conn, buf, cx),
            State::Connecting(_) if mask & RDHUP != 0 => Err(Close::Abort),
            State::TlsDns { .. } | State::Connecting(_) | State::Refusing(_) if broken => {
                Err(Close::Abort)
            }
            State::TlsDns { .. } | State::Connecting(_) => Ok(()),
            State::Refusing(queue) => {
                queue.flush(&conn.client.stream, cx.now)?;
                if queue.is_empty() {
                    Err(Close::Abort)
                } else {
                    Ok(())
                }
            }
            State::Relaying(relay) => {
                self.relay_event(&mut conn.client, relay, Side::Client, mask, buf, cx)
            }
        }
    }

    fn upstream_event(&mut self, conn: &mut Conn, mask: u32, buf: &mut [u8], cx: Cx) -> Step {
        match &mut conn.state {
            State::Connecting(next) => {
                if mask & ERR != 0 || !matches!(next.upstream.stream.take_error(), Ok(None)) {
                    return Err(Close::Abort);
                }
                self.start_relay(conn, cx)
            }
            State::Relaying(relay) => {
                self.relay_event(&mut conn.client, relay, Side::Upstream, mask, buf, cx)
            }
            _ => Ok(()),
        }
    }

    fn read_tls_hello(&mut self, conn: &mut Conn, buf: &mut [u8], cx: Cx) -> Step {
        let State::TlsHello(reader) = &mut conn.state else {
            return Ok(());
        };
        let info = loop {
            match read_some(&conn.client.stream, buf)? {
                None => return Ok(()),
                Some(0) => return Err(Close::Abort),
                Some(n) => {
                    if let Some(info) = reader.feed(&buf[..n]) {
                        break info;
                    }
                }
            }
        };
        let raw = std::mem::take(reader).into_raw();
        let blocked = cx.shared.blocked();
        if info.has_ech && (blocked.is_active() || !cx.shared.metered().is_empty()) {
            return cx.refuse();
        }
        let Some(host) = info.sni else {
            return cx.refuse();
        };
        if blocked.rules.is_blocked(&host) {
            cx.refuse_site(&host, &blocked);
            return Err(Close::Abort);
        }
        // TLS requires a valid host name (never a bare IP literal).
        if ip_literal(&host).is_some() || !is_name(&host) {
            return cx.refuse();
        }
        let dst = conn.dst.ip();
        if let Some(allowed) = cx.shared.names.check_cached(&host, dst) {
            return self.tls_resolved(conn, host, raw, allowed, cx);
        }
        conn.state = State::TlsDns {
            host: host.clone(),
            raw,
        };
        conn.client.watch(&self.epoll, 0)?;
        self.resolve(conn.id, dst, host, cx);
        Ok(())
    }

    fn tls_resolved(
        &mut self,
        conn: &mut Conn,
        host: String,
        raw: Vec<u8>,
        allowed: bool,
        cx: Cx,
    ) -> Step {
        if !allowed {
            return cx.refuse();
        }
        cx.shared.record_metered(&[&host], cx.now);
        self.connect(conn, raw, None, vec![host], cx)
    }

    fn read_http_first(&mut self, conn: &mut Conn, buf: &mut [u8], cx: Cx) -> Step {
        while matches!(
            conn.state,
            State::HttpFirst {
                dns_pending: false,
                ..
            }
        ) {
            match read_some(&conn.client.stream, buf)? {
                None => break,
                Some(0) => return Err(Close::Abort),
                Some(n) => self.feed_first(conn, &buf[..n], None, cx)?,
            }
        }
        Ok(())
    }

    fn feed_first(
        &mut self,
        conn: &mut Conn,
        chunk: &[u8],
        known: Option<(&str, bool)>,
        cx: Cx,
    ) -> Step {
        let State::HttpFirst {
            gate,
            out,
            dns_pending,
        } = &mut conn.state
        else {
            return Ok(());
        };
        let route = Route::new(cx.shared, conn.dst.ip(), known);
        let result = gate.feed(chunk, &route, out);
        *dns_pending = false;
        match (result, route.unknown.take()) {
            (Ok(()), _) if gate.started() => {
                let (gate, out) = (std::mem::take(gate), std::mem::take(out));
                let hosts = gate.first_hosts().to_vec();
                self.connect(conn, out, Some(gate), hosts, cx)
            }
            (Ok(()), _) => conn.client.watch(&self.epoll, READ),
            (Err(Stop::Invalid), Some(host)) => {
                *dns_pending = true;
                conn.client.watch(&self.epoll, 0)?;
                self.resolve(conn.id, conn.dst.ip(), host, cx);
                Ok(())
            }
            (Err(Stop::Invalid), None) => cx.refuse(),
            (Err(Stop::Blocked(host)), _) => {
                let meta = cx.refuse_site(&host, &route.blocked);
                let rules = &route.blocked.rules;
                let page = block_response(&host, meta.as_ref(), rules, deepwork_core::now());
                let mut queue = WriteQueue::default();
                queue.write(&conn.client.stream, page.as_bytes(), cx.now)?;
                if queue.is_empty() {
                    return Err(Close::Abort);
                }
                conn.state = State::Refusing(queue);
                conn.client.watch(&self.epoll, OUT)
            }
        }
    }

    fn connect(
        &mut self,
        conn: &mut Conn,
        first: Vec<u8>,
        gate: Option<Box<HttpGate>>,
        hosts: Vec<String>,
        cx: Cx,
    ) -> Step {
        let (stream, connected) = connect_marked(conn.dst)?;
        let mut upstream = Watched::new(stream, TAG_UPSTREAM, conn.id);
        if !connected {
            // Connecting may take as long as the handshake again.
            self.set_timer(conn, cx.now + self.timeouts.handshake);
            conn.client.watch(&self.epoll, RDHUP)?;
            upstream.watch(&self.epoll, OUT | RDHUP)?;
        }
        conn.state = State::Connecting(Connecting {
            upstream,
            first,
            gate,
            hosts,
        });
        if connected {
            self.start_relay(conn, cx)
        } else {
            Ok(())
        }
    }

    fn start_relay(&mut self, conn: &mut Conn, cx: Cx) -> Step {
        let waiting = State::Refusing(WriteQueue::default());
        let State::Connecting(next) = std::mem::replace(&mut conn.state, waiting) else {
            return Ok(());
        };
        if cx.shared.blocked().any(&next.hosts) {
            return Err(Close::Abort);
        }
        let mut relay = Box::new(Relay {
            conn_id: conn.id,
            upstream: next.upstream,
            dst: conn.dst.ip(),
            hosts: next.hosts,
            upgrade_probe: next
                .gate
                .as_ref()
                .filter(|g| g.awaiting_upgrade())
                .map(|_| vec![]),
            gate: next.gate,
            dns_pending: false,
            from_client: Flow::default(),
            from_upstream: Flow::default(),
            last_activity: cx.now,
            last_meter: None,
        });
        relay
            .from_client
            .queue
            .write(&relay.upstream.stream, &next.first, cx.now)?;
        let ready = self.settle(&mut conn.client, &mut relay);
        cx.shared.active_relays.fetch_add(1, Ordering::Relaxed);
        conn.state = State::Relaying(relay);
        self.set_timer(conn, cx.now + self.timeouts.idle);
        ready
    }

    /// Handle an event of `side`'s socket.
    fn relay_event(
        &self,
        client: &mut Watched,
        relay: &mut Relay,
        side: Side,
        mask: u32,
        buf: &mut [u8],
        cx: Cx,
    ) -> Step {
        if mask & OUT != 0 {
            let other = if side == Side::Client {
                Side::Upstream
            } else {
                Side::Client
            };
            let (flow, _, target) = relay.flow(client, other);
            if flow.queue.flush(target, cx.now)? > 0 {
                relay.touch(cx);
            }
        }
        if mask & (READ | HUP | ERR) != 0 {
            self.read_relay(client, relay, side, buf, cx)?;
        }
        if mask & ERR != 0 {
            return Err(Close::Abort);
        }
        self.settle(client, relay)
    }

    /// Pass on what `side` sent, as far as the other side takes it.
    fn read_relay(
        &self,
        client: &Watched,
        relay: &mut Relay,
        side: Side,
        buf: &mut [u8],
        cx: Cx,
    ) -> Step {
        while !(side == Side::Client && (relay.dns_pending || relay.upgrade_probe.is_some())) {
            let gated = side == Side::Client && relay.gate.is_some();
            let (flow, source, target) = relay.flow(client, side);
            let room = flow.queue.room().min(buf.len());
            if flow.eof || room == 0 {
                break;
            }
            let data = match read_some(source, &mut buf[..room])? {
                None => break,
                Some(0) => {
                    flow.eof = true;
                    // Hung up without an answer to a WebSocket upgrade.
                    let unanswered = side == Side::Upstream && relay.upgrade_probe.is_some();
                    return if unanswered {
                        Err(Close::Abort)
                    } else {
                        Ok(())
                    };
                }
                Some(n) => &buf[..n],
            };
            if gated {
                self.feed_relay(relay, None, cx, |gate, route, out| {
                    gate.feed(data, route, out)
                })?;
                continue;
            }
            flow.queue.write(target, data, cx.now)?;
            relay.touch(cx);
            if side == Side::Upstream
                && let Some(switched) = relay.upgrade_answer(data)
            {
                self.feed_relay(relay, None, cx, |gate, route, out| {
                    gate.upgrade_answered(switched, route, out)
                })?;
            }
        }
        Ok(())
    }

    /// Send the server the requests that `feed` lets through.
    fn feed_relay(
        &self,
        relay: &mut Relay,
        known: Option<(&str, bool)>,
        cx: Cx,
        feed: impl FnOnce(&mut HttpGate, &Route, &mut Vec<u8>) -> Result<(), Stop>,
    ) -> Step {
        relay.touch(cx);
        relay.dns_pending = false;
        let Some(gate) = &mut relay.gate else {
            return Ok(());
        };
        let route = Route::new(cx.shared, relay.dst, known);
        let mut out = Vec::new();
        let result = feed(gate, &route, &mut out);
        relay
            .from_client
            .queue
            .write(&relay.upstream.stream, &out, cx.now)?;
        match (result, route.unknown.take()) {
            (Ok(()), _) => Ok(()),
            (Err(Stop::Invalid), Some(host)) => {
                relay.dns_pending = true;
                self.resolve(relay.conn_id, relay.dst, host, cx);
                Ok(())
            }
            (Err(Stop::Invalid), None) => Err(Close::Abort),
            (Err(Stop::Blocked(host)), _) => {
                cx.refuse_site(&host, &route.blocked);
                Err(Close::Abort)
            }
        }
    }

    /// Tell each side when the other is done, and wait for what comes next.
    fn settle(&self, client: &mut Watched, relay: &mut Relay) -> Step {
        for side in [Side::Client, Side::Upstream] {
            let (flow, _, target) = relay.flow(client, side);
            if flow.eof && flow.queue.is_empty() && !flow.shut {
                let _ = target.shutdown(Shutdown::Write);
                flow.shut = true;
            }
        }
        let (up, down) = (&relay.from_client, &relay.from_upstream);
        if up.shut && down.shut {
            return Err(Close::Finished);
        }
        let events = |from: &Flow, to: &Flow, held: bool| {
            let read = !from.eof && !held && from.queue.room() > 0;
            (if read { READ } else { 0 }) | (if to.queue.is_empty() { 0 } else { OUT })
        };
        let held = relay.dns_pending || relay.upgrade_probe.is_some();
        client.watch(&self.epoll, events(up, down, held))?;
        relay.upstream.watch(&self.epoll, events(down, up, false))
    }

    /// Relay between two sockets.
    #[cfg(test)]
    pub(super) fn relay(
        &mut self,
        client: TcpStream,
        upstream: TcpStream,
        gate: Option<HttpGate>,
        hosts: Vec<String>,
        cx: Cx,
    ) {
        upstream.set_nonblocking(true).unwrap();
        let upstream = Watched::new(upstream, TAG_UPSTREAM, self.last_conn_id + 1);
        let next = Connecting {
            upstream,
            first: vec![],
            gate: gate.map(Box::new),
            hosts,
        };
        let dst = SocketAddr::new(super::tests::LOCAL, 0);
        let id = self
            .add(client, dst, None, State::Connecting(next), cx)
            .unwrap();
        self.step(id, cx, |r, conn| r.start_relay(conn, cx));
    }

    /// Handle a client that wants to go to `dst`.
    #[cfg(test)]
    pub(super) fn handle(&mut self, client: TcpStream, kind: Kind, dst: SocketAddr, cx: Cx) {
        if let Some(id) = self.add(client, dst, None, State::Owner(kind), cx) {
            self.step(id, cx, |r, conn| r.start_reading(conn));
        }
    }
}

/// One reactor per processor core, up to [`MAX_REACTORS`].
pub(super) fn reactor_count() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().min(MAX_REACTORS))
}

type Pool = (Vec<Arc<Inbox>>, Vec<JoinHandle<()>>);

/// Start `count` reactors and the threads for lookups. The first reactor
/// accepts the connections, and shares them with the others.
pub(super) fn start_pool(
    listeners: Vec<(TcpListener, Kind)>,
    shared: &Arc<Shared>,
    count: usize,
) -> io::Result<Pool> {
    let lookup = Arc::new(LookupPool::new(LOOKUP_WORKERS));
    shared.set_lookup_pool(lookup.clone());
    let reactors = (0..count).map(|_| Reactor::new(shared, &lookup, Timeouts::default()));
    let mut reactors = reactors.collect::<io::Result<Vec<_>>>()?;
    let inboxes: Vec<_> = reactors.iter().map(|r| r.inbox.clone()).collect();
    reactors[0].listen(listeners, &inboxes[1..])?;
    let threads = reactors.into_iter().enumerate().map(|(i, reactor)| {
        let thread = std::thread::Builder::new().name(format!("proxy-reactor-{i}"));
        thread.spawn(move || reactor.run())
    });
    Ok((inboxes, threads.collect::<io::Result<_>>()?))
}

/// Give a reactor of its own one job, until its connections are closed.
#[cfg(test)]
pub(super) fn run_single(
    shared: &Arc<Shared>,
    timeouts: Timeouts,
    job: impl FnOnce(&mut Reactor, Cx),
) {
    let mut reactor = Reactor::new(shared, &Arc::new(LookupPool::new(1)), timeouts).unwrap();
    reactor.exit_when_empty = true;
    job(
        &mut reactor,
        Cx {
            shared,
            now: Instant::now(),
        },
    );
    reactor.run();
}
