//! Whose a connection to the filter is, so one user can't take all of its
//! connections.
//!
//! Asks the kernel for the one socket (`NETLINK_SOCK_DIAG`). Where it can't
//! say, for example in a restricted container, `/proc/net/tcp{,6}` is searched
//! instead, from then on.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

/// `SOCK_DIAG_BY_FAMILY` from `<linux/sock_diag.h>`.
const SOCK_DIAG_BY_FAMILY: u16 = 20;
/// Size of `nlmsghdr` and `inet_diag_req_v2`.
const REQUEST_LEN: usize = 16 + 56;
/// Size of `nlmsghdr` and `inet_diag_msg`.
const REPLY_LEN: usize = 16 + 72;

/// The client's end of a connection and the other one, both IPv4 or both IPv6.
pub(super) type Ends = (SocketAddr, SocketAddr);

/// The user of a socket, `Ok(None)` without one, or an error number.
pub(super) type Answer = Result<Option<u32>, i32>;

/// How the kernel may list a connection, in the order to try: IPv6 sockets
/// have IPv4 connections too.
pub(super) fn listed_as(local: SocketAddr, remote: SocketAddr) -> Vec<Ends> {
    let ends = |l: IpAddr, r: IpAddr| {
        (
            SocketAddr::new(l, local.port()),
            SocketAddr::new(r, remote.port()),
        )
    };
    match (local.ip().to_canonical(), remote.ip().to_canonical()) {
        (IpAddr::V4(l), IpAddr::V4(r)) => {
            let v4 = ends(l.into(), r.into());
            let mapped = ends(l.to_ipv6_mapped().into(), r.to_ipv6_mapped().into());
            if local.is_ipv6() || remote.is_ipv6() {
                vec![mapped, v4]
            } else {
                vec![v4, mapped]
            }
        }
        (l @ IpAddr::V6(_), r @ IpAddr::V6(_)) => vec![ends(l, r)],
        _ => vec![],
    }
}

fn family(ends: Ends) -> u8 {
    (if ends.0.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    }) as u8
}

/// Ports and addresses as in `inet_diag_sockid`.
fn socket_id((local, remote): Ends) -> [u8; 36] {
    let mut id = [0; 36];
    id[..2].copy_from_slice(&local.port().to_be_bytes());
    id[2..4].copy_from_slice(&remote.port().to_be_bytes());
    for (at, ip) in [(4, local.ip()), (20, remote.ip())] {
        match ip {
            IpAddr::V4(ip) => id[at..at + 4].copy_from_slice(&ip.octets()),
            IpAddr::V6(ip) => id[at..at + 16].copy_from_slice(&ip.octets()),
        }
    }
    id
}

/// Ask for the socket with these ends. A `probe` asks for all sockets in no
/// state, so for none: it fails only if the kernel can't answer at all.
pub(super) fn request(ends: Ends, probe: bool, seq: u32) -> Vec<u8> {
    let mut flags = libc::NLM_F_REQUEST;
    if probe {
        flags |= libc::NLM_F_ROOT | libc::NLM_F_MATCH;
    }
    let mut request = Vec::with_capacity(REQUEST_LEN);
    request.extend((REQUEST_LEN as u32).to_ne_bytes());
    request.extend(SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    request.extend((flags as u16).to_ne_bytes());
    request.extend(seq.to_ne_bytes());
    request.extend([0; 4]);
    request.extend([family(ends), libc::IPPROTO_TCP as u8, 0, 0]);
    if !probe {
        request.extend([0xFF; 4]); // any state
        request.extend(socket_id(ends));
        request.extend([0; 4]); // any interface
        request.extend([0xFF; 8]); // INET_DIAG_NOCOOKIE
    }
    request.resize(REQUEST_LEN, 0);
    request
}

/// What the kernel answered. `EPROTO` stands for something else.
pub(super) fn parse_reply(reply: &[u8], ends: Ends, seq: u32) -> Answer {
    let word = |at: usize| {
        let bytes = reply.get(at..).and_then(|b| b.first_chunk());
        bytes.map(|b| u32::from_ne_bytes(*b)).ok_or(libc::EPROTO)
    };
    let len = word(0)? as usize;
    if len > reply.len() || word(8)? != seq {
        return Err(libc::EPROTO);
    }
    match u16::from_ne_bytes([reply[4], reply[5]]) {
        kind if kind == libc::NLMSG_DONE as u16 => Ok(None),
        kind if kind == libc::NLMSG_ERROR as u16 => match word(16)? as i32 {
            0 => Ok(None),
            error => Err(error.saturating_neg()),
        },
        SOCK_DIAG_BY_FAMILY if len >= REPLY_LEN => {
            let found = reply[16] == family(ends) && reply[20..56] == socket_id(ends);
            if found { word(80).map(Some) } else { Ok(None) }
        }
        _ => Err(libc::EPROTO),
    }
}

/// A socket that only the kernel answers.
fn open() -> io::Result<Socket> {
    let protocol = Protocol::from(libc::NETLINK_SOCK_DIAG);
    let socket = Socket::new(Domain::from(libc::AF_NETLINK), Type::DGRAM, Some(protocol))?;
    // A stalled kernel must not hold up the thread.
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    // SAFETY: a zeroed `sockaddr_nl` with its family is the kernel's address.
    let ((), kernel) = unsafe {
        SockAddr::try_init(|storage, len| {
            (*storage.cast::<libc::sockaddr_nl>()).nl_family = libc::AF_NETLINK as _;
            *len = size_of::<libc::sockaddr_nl>() as _;
            Ok(())
        })?
    };
    socket.connect(&kernel)?;
    Ok(socket)
}

thread_local! {
    /// The socket of the last question and its number.
    static NETLINK: RefCell<Option<(Socket, u32)>> = const { RefCell::new(None) };
}

fn ask_kernel(ends: Ends, probe: bool) -> Answer {
    let errno = |e: io::Error| e.raw_os_error().unwrap_or(libc::EIO);
    NETLINK.with_borrow_mut(|idle| {
        // Not used again after an error or a probe: more answers may follow.
        let (mut socket, last) = match idle.take() {
            Some(open) => open,
            None => (open().map_err(errno)?, 0),
        };
        let seq = last.wrapping_add(1);
        socket.send(&request(ends, probe, seq)).map_err(errno)?;
        let mut reply = [0; 4096];
        let len = socket.read(&mut reply).map_err(errno)?;
        let answer = parse_reply(&reply[..len], ends, seq);
        if !probe && answer != Err(libc::EPROTO) {
            *idle = Some((socket, seq));
        }
        answer
    })
}

/// Whether the kernel will never answer.
fn unsupported(errno: i32) -> bool {
    use libc::{EACCES, EAFNOSUPPORT, ENOENT, EOPNOTSUPP, EPERM, EPROTONOSUPPORT};
    [
        ENOENT,
        EPROTONOSUPPORT,
        EAFNOSUPPORT,
        EACCES,
        EPERM,
        EOPNOTSUPP,
    ]
    .contains(&errno)
}

/// Asks the kernel with `ask`, or `/proc` once that turns out not to work.
pub(super) struct Resolver<A> {
    pub(super) ask: A,
    pub(super) kernel_answers: OnceLock<bool>,
}

impl<A: Fn(Ends, bool) -> Answer> Resolver<A> {
    pub(super) const fn new(ask: A) -> Self {
        Self {
            ask,
            kernel_answers: OnceLock::new(),
        }
    }

    pub(super) fn resolve(
        &self,
        listed_as: &[Ends],
        search_proc: impl FnOnce(&[Ends]) -> Option<u32>,
    ) -> Option<u32> {
        if self.kernel_answers.get() != Some(&false) {
            match self.ask_all(listed_as) {
                Ok(found) => return found,
                Err(errno) if unsupported(errno) => drop(self.kernel_answers.set(false)),
                Err(_) => {}
            }
        }
        search_proc(listed_as)
    }

    fn ask_all(&self, listed_as: &[Ends]) -> Answer {
        for (i, &ends) in listed_as.iter().enumerate() {
            match (self.ask)(ends, false) {
                Ok(None) => {}
                Ok(found) => {
                    let _ = self.kernel_answers.set(true);
                    return Ok(found);
                }
                // No such socket, or no support for such questions.
                Err(libc::ENOENT) => {
                    if self.kernel_answers.get().is_none() {
                        (self.ask)(ends, true)?;
                        let _ = self.kernel_answers.set(true);
                    }
                }
                // No IPv6 at all.
                Err(libc::EAFNOSUPPORT) if i > 0 => {}
                Err(errno) => return Err(errno),
            }
        }
        Ok(None)
    }
}

/// The user whose socket connects from `local` to `remote` (the client's
/// own view: the firewall's redirect to the filter doesn't show there).
pub fn owner(local: SocketAddr, remote: SocketAddr) -> Option<u32> {
    static RESOLVER: Resolver<fn(Ends, bool) -> Answer> = Resolver::new(ask_kernel);
    RESOLVER.resolve(&listed_as(local, remote), |listed_as| {
        listed_as.iter().find_map(|&ends| {
            let table = if ends.0.is_ipv4() {
                "/proc/net/tcp"
            } else {
                "/proc/net/tcp6"
            };
            owner_in(BufReader::new(File::open(table).ok()?), ends)
        })
    })
}

/// [`owner`] in `/proc/net/tcp` or `/proc/net/tcp6`.
pub(super) fn owner_in(table: impl BufRead, (local, remote): Ends) -> Option<u32> {
    let (local, remote) = (proc_address(local), proc_address(remote));
    table
        .lines()
        .skip(1)
        .map_while(Result::ok)
        .find_map(|line| {
            let mut fields = line.split_ascii_whitespace().skip(1);
            let found = fields.next()? == local && fields.next()? == remote;
            if found {
                fields.nth(4)?.parse().ok()
            } else {
                None
            }
        })
}

/// An address as `/proc/net/tcp{,6}` has it: words in host order, and the port.
fn proc_address(address: SocketAddr) -> String {
    let octets = match address.ip() {
        IpAddr::V4(ip) => ip.octets().to_vec(),
        IpAddr::V6(ip) => ip.octets().to_vec(),
    };
    let words = octets
        .as_chunks()
        .0
        .iter()
        .map(|w| format!("{:08X}", u32::from_ne_bytes(*w)));
    format!("{}:{:04X}", words.collect::<String>(), address.port())
}
