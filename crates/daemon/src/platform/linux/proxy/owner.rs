//! Whose a connection to the filter is, so one user can't take all of its
//! connections.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const HEX: &[u8; 16] = b"0123456789ABCDEF";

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
