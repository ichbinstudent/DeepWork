//! Managing a marked section of `/etc/hosts`.

use std::cmp::Ordering;
#[cfg(test)]
#[cfg(test)]
use std::collections::BTreeSet;
use std::collections::HashSet;

pub const BEGIN: &str = "# >>> deepwork >>> (managed automatically, do not edit)";
pub const END: &str = "# <<< deepwork <<<";

/// Common subdomains added for every blocked domain. `/etc/hosts` has no
/// wildcards, so this covers the usual entry points.
const PREFIXES: &[&str] = &[
    "", "www.", "m.", "mobile.", "old.", "new.", "web.", "app.", "en.", "de.", "touch.",
];

/// Only this many domains (e.g. of an imported list) get every prefix; the
/// rest only `www.`, to keep the hosts file a reasonable size.
const FULL_EXPANSION_LIMIT: usize = 2000;

/// Defensive cap on how many domains from `domains` are expanded into the
/// hosts file, matching the daemon's global website limit.
pub const MAX_HOSTS_DOMAINS: usize = crate::state::MAX_TOTAL_WEBSITES;

/// Every lookup on the computer is compared with the [`main_names`], so they
/// can't be as many as the names in the file.
pub const MAX_MAIN_NAMES: usize = 5000;

/// Compare two `(prefix, domain)` byte pairs in the exact lexicographic order
/// of their concatenation `prefix + domain`, without allocating.
#[inline]
fn cmp_host_pair(a: &(&[u8], &[u8]), b: &(&[u8], &[u8])) -> Ordering {
    let (mut a0, mut a1) = *a;
    let (mut b0, mut b1) = *b;
    if a0 == b0 {
        return a1.cmp(b1);
    }
    loop {
        if a0.is_empty() {
            if a1.is_empty() {
                return if b0.is_empty() && b1.is_empty() {
                    Ordering::Equal
                } else {
                    Ordering::Less
                };
            }
            a0 = a1;
            a1 = &[];
        }
        if b0.is_empty() {
            if b1.is_empty() {
                return Ordering::Greater;
            }
            b0 = b1;
            b1 = &[];
        }
        let n = a0.len().min(b0.len());
        match a0[..n].cmp(&b0[..n]) {
            Ordering::Equal => {
                a0 = &a0[n..];
                b0 = &b0[n..];
            }
            ord => return ord,
        }
    }
}

/// Equality check for two `(prefix, domain)` byte pairs by their concatenation.
#[inline]
fn eq_host_pair(a: &(&[u8], &[u8]), b: &(&[u8], &[u8])) -> bool {
    a.0.len() + a.1.len() == b.0.len() + b.1.len() && cmp_host_pair(a, b) == Ordering::Equal
}

/// Fast SWAR search for the first occurrence of `needle` in `bytes`.
#[inline]
fn find_byte(bytes: &[u8], needle: u8) -> Option<usize> {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let mask = (needle as u64) * LO;

    let mut offset = 0;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_ne_bytes(*chunk);
        let x = word ^ mask;
        let has_zero = x.wrapping_sub(LO) & !x & HI;
        if has_zero != 0 {
            let byte_idx = if cfg!(target_endian = "little") {
                (has_zero.trailing_zeros() / 8) as usize
            } else {
                (has_zero.leading_zeros() / 8) as usize
            };
            return Some(offset + byte_idx);
        }
        offset += 8;
    }
    rem.iter().position(|&b| b == needle).map(|i| offset + i)
}

/// Split off the first line from `bytes`, matching [`str::lines`] semantics
/// (`\n` and `\r\n` terminators, no trailing empty line after a final newline).
#[inline]
fn next_line<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    if bytes.is_empty() {
        return None;
    }
    match find_byte(bytes, b'\n') {
        Some(idx) => {
            let mut line = &bytes[..idx];
            if line.ends_with(b"\r") {
                line = &line[..line.len() - 1];
            }
            *bytes = &bytes[idx + 1..];
            Some(line)
        }
        None => {
            let line = *bytes;
            *bytes = &[];
            Some(line)
        }
    }
}

/// Whether `line` equals `marker` after trimming trailing ASCII whitespace
/// (including `\r`).
#[inline]
fn line_matches_marker(line: &[u8], marker: &[u8]) -> bool {
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.iter().all(u8::is_ascii_whitespace))
}

/// Whether `line` contains only ASCII whitespace.
#[inline]
fn is_blank_ascii(line: &[u8]) -> bool {
    line.iter().all(u8::is_ascii_whitespace)
}

/// Whether the raw hosts file bytes contain our managed section.
pub fn has_section_bytes(mut content: &[u8]) -> bool {
    let begin = BEGIN.as_bytes();
    while let Some(pos) = find_byte(content, b'#') {
        let at_line_start = pos == 0 || content[pos - 1] == b'\n';
        let mut rest = &content[pos..];
        if at_line_start
            && let Some(line) = next_line(&mut rest)
            && line_matches_marker(line, begin)
        {
            return true;
        }
        content = &content[pos + 1..];
    }
    false
}

fn strip_bytes_with_extra_capacity(mut content: &[u8], extra_capacity: usize) -> Vec<u8> {
    let begin = BEGIN.as_bytes();
    let end = END.as_bytes();
    let mut kept: Vec<&[u8]> = Vec::new();
    let mut inside = false;
    while !content.is_empty() {
        if inside {
            // Fast-skip managed section entries by jumping straight to `#`
            // bytes, which can start `END`.
            let Some(pos) = find_byte(content, b'#') else {
                break;
            };
            let at_line_start = pos == 0 || content[pos - 1] == b'\n';
            if at_line_start {
                let mut rest = &content[pos..];
                if let Some(line) = next_line(&mut rest)
                    && line_matches_marker(line, end)
                {
                    inside = false;
                    content = rest;
                    continue;
                }
            }
            content = &content[pos + 1..];
        } else if let Some(line) = next_line(&mut content) {
            if line_matches_marker(line, begin) {
                inside = true;
            } else {
                kept.push(line);
            }
        }
    }
    while kept.last().is_some_and(|l| is_blank_ascii(l)) {
        kept.pop();
    }
    let body_len: usize = kept.iter().map(|l| l.len() + 1).sum::<usize>().max(1);
    let mut out = Vec::with_capacity(body_len + extra_capacity);
    if kept.is_empty() {
        out.push(b'\n');
    } else {
        for line in kept {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

/// Remove our section from an existing raw hosts file without transcoding
/// non-managed bytes.
#[cfg(test)]
pub fn strip_bytes(content: &[u8]) -> Vec<u8> {
    strip_bytes_with_extra_capacity(content, 0)
}

/// A sorted stream of `(prefix, domain)` borrowed byte slices.
struct HostStream<'a> {
    prefix: &'a [u8],
    items: &'a [&'a [u8]],
    idx: usize,
}

impl<'a> HostStream<'a> {
    #[inline]
    fn current(&self) -> (&'a [u8], &'a [u8]) {
        (self.prefix, self.items[self.idx])
    }
}

/// Our managed section as raw bytes for `domains` (most important first,
/// expanded with common subdomains) and `exact` (added as-is), or an empty
/// `Vec` when nothing is blocked.
pub fn render_section_bytes(domains: &[String], exact: &[&str]) -> Vec<u8> {
    if domains.is_empty() && exact.is_empty() {
        return Vec::new();
    }
    let capped = domains.len().min(MAX_HOSTS_DOMAINS);
    let mut all_domains: Vec<&[u8]> = domains[..capped].iter().map(String::as_bytes).collect();
    let mut first_full: Vec<&[u8]> = if capped > FULL_EXPANSION_LIMIT {
        all_domains[..FULL_EXPANSION_LIMIT].to_vec()
    } else {
        Vec::new()
    };

    all_domains.sort_unstable();
    all_domains.dedup();
    if !first_full.is_empty() {
        first_full.sort_unstable();
        first_full.dedup();
    }
    let full_slice: &[&[u8]] = if capped > FULL_EXPANSION_LIMIT {
        &first_full
    } else {
        &all_domains
    };

    let mut exact_sorted: Vec<&[u8]> = exact.iter().map(|h| h.as_bytes()).collect();
    exact_sorted.sort_unstable();
    exact_sorted.dedup();

    // Pre-size output buffer to the exact upper bound (exact when no cross-prefix
    // duplicates exist). Per host: "0.0.0.0 " (8) + host + "\n:: " (4) + host + "\n" (1).
    let all_bytes: usize = all_domains.iter().map(|d| d.len()).sum();
    let full_bytes: usize = if capped > FULL_EXPANSION_LIMIT {
        full_slice.iter().map(|d| d.len()).sum()
    } else {
        all_bytes
    };
    let exact_bytes: usize = exact_sorted.iter().map(|h| h.len()).sum();
    let mut entries_bytes = 0usize;
    for p in &PREFIXES[..2] {
        entries_bytes += all_domains.len() * (13 + 2 * p.len()) + 2 * all_bytes;
    }
    for p in &PREFIXES[2..] {
        entries_bytes += full_slice.len() * (13 + 2 * p.len()) + 2 * full_bytes;
    }
    entries_bytes += exact_sorted.len() * 13 + 2 * exact_bytes;

    // Build up to 12 already-sorted streams (one per prefix + exact) and merge
    // them directly into `out` in exact lexicographic order with zero per-host
    // heap allocations.
    let mut streams: Vec<HostStream<'_>> = Vec::with_capacity(PREFIXES.len() + 1);
    if !all_domains.is_empty() {
        for p in &PREFIXES[..2] {
            streams.push(HostStream {
                prefix: p.as_bytes(),
                items: &all_domains,
                idx: 0,
            });
        }
    }
    if !full_slice.is_empty() {
        for p in &PREFIXES[2..] {
            streams.push(HostStream {
                prefix: p.as_bytes(),
                items: full_slice,
                idx: 0,
            });
        }
    }
    if !exact_sorted.is_empty() {
        streams.push(HostStream {
            prefix: b"",
            items: &exact_sorted,
            idx: 0,
        });
    }
    streams.sort_by(|a, b| cmp_host_pair(&a.current(), &b.current()));

    let mut out = Vec::with_capacity(BEGIN.len() + 1 + entries_bytes + END.len() + 1);
    out.extend_from_slice(BEGIN.as_bytes());
    out.push(b'\n');

    let mut last: Option<(&[u8], &[u8])> = None;
    while !streams.is_empty() {
        let pair = streams[0].current();
        if last.is_none_or(|prev| !eq_host_pair(&prev, &pair)) {
            out.extend_from_slice(b"0.0.0.0 ");
            out.extend_from_slice(pair.0);
            out.extend_from_slice(pair.1);
            out.extend_from_slice(b"\n:: ");
            out.extend_from_slice(pair.0);
            out.extend_from_slice(pair.1);
            out.push(b'\n');
            last = Some(pair);
        }

        streams[0].idx += 1;
        if streams[0].idx == streams[0].items.len() {
            streams.remove(0);
        } else if streams.len() > 1 {
            let next_pair = streams[0].current();
            if cmp_host_pair(&next_pair, &streams[1].current()) == Ordering::Greater {
                let mut pos = 1;
                while pos + 1 < streams.len()
                    && cmp_host_pair(&next_pair, &streams[pos + 1].current()) == Ordering::Greater
                {
                    pos += 1;
                }
                streams[..=pos].rotate_left(1);
            }
        }
    }

    out.extend_from_slice(END.as_bytes());
    out.push(b'\n');
    out
}

/// The first [`MAX_MAIN_NAMES`] names in the section for `domains` and
/// `exact` (see [`render_section_bytes`]), most important first.
pub fn main_names(domains: &[String], exact: &[&str]) -> Vec<String> {
    let mut seen = HashSet::new();
    let exact = exact.iter().map(|host| (*host).to_string());
    exact
        .chain(expanded(domains))
        .filter(|name| seen.insert(name.clone()))
        .take(MAX_MAIN_NAMES)
        .collect()
}

fn expanded(domains: &[String]) -> impl Iterator<Item = String> {
    domains
        .iter()
        .take(MAX_HOSTS_DOMAINS)
        .enumerate()
        .flat_map(|(i, domain)| {
            let prefixes = if i < FULL_EXPANSION_LIMIT {
                PREFIXES
            } else {
                &PREFIXES[..2]
            };
            prefixes.iter().map(move |p| format!("{p}{domain}"))
        })
}

/// The full hosts file bytes with any existing section replaced by `section`
/// (from [`render_section_bytes`], or empty to remove it).
pub fn apply_section_bytes(content: &[u8], section: &[u8]) -> Vec<u8> {
    let extra = if section.is_empty() {
        0
    } else {
        1 + section.len()
    };
    let mut out = strip_bytes_with_extra_capacity(content, extra);
    if !section.is_empty() {
        out.push(b'\n');
        out.extend_from_slice(section);
    }
    out
}

/// The host names for `domains`, which come most important first (see
/// [`crate::state::Plan::priority`]): at most [`MAX_HOSTS_DOMAINS`] domains
/// are expanded, and the first [`FULL_EXPANSION_LIMIT`] get every common
/// subdomain. Domains added later go to the back, so they can't take
/// subdomains away from domains that were blocked already.
#[cfg(test)]
pub fn expand(domains: &[String]) -> BTreeSet<String> {
    expanded(domains).collect()
}

/// The hosts file's bytes as text, one character per byte (Latin-1), so
/// that [`to_bytes`] gives back exactly the same bytes, whatever the
/// encoding. Our own lines are ASCII.
#[cfg(test)]
pub fn from_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// The inverse of [`from_bytes`].
#[cfg(test)]
pub fn to_bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect()
}

/// Whether the file has our section.
#[cfg(test)]
pub fn has_section(content: &str) -> bool {
    content.lines().any(|l| l.trim_end() == BEGIN)
}

/// Remove our section from an existing hosts file.
#[cfg(test)]
pub fn strip(content: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in content.lines() {
        if line.trim_end() == BEGIN {
            inside = true;
        } else if inside && line.trim_end() == END {
            inside = false;
        } else if !inside {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Our managed section for `domains` (most important first, expanded with
/// common subdomains) and `exact` (added as-is), or an empty string when
/// nothing is blocked.
#[cfg(test)]
pub fn render_section(domains: &[String], exact: &[&str]) -> String {
    String::from_utf8(render_section_bytes(domains, exact))
        .expect("rendered hosts section is valid UTF-8")
}

/// The full hosts file with any existing section replaced by `section`
/// (from [`render_section`], or empty to remove it).
#[cfg(test)]
pub fn apply_section(content: &str, section: &str) -> String {
    let mut s = strip(content);
    if !section.is_empty() {
        s.reserve(1 + section.len());
        s.push('\n');
        s.push_str(section);
    }
    s
}

/// The full hosts file with our section reflecting `domains` (most
/// important first, expanded with common subdomains) and `exact` (added
/// as-is).
#[cfg(test)]
pub fn render(content: &str, domains: &[String], exact: &BTreeSet<String>) -> String {
    let exact_refs: Vec<&str> = exact.iter().map(String::as_str).collect();
    let section = render_section(domains, &exact_refs);
    apply_section(content, &section)
}

#[cfg(test)]
mod tests;
