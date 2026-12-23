//! Line-based domain list parsing and shared domain normalization helpers.

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

use crate::model::normalize_domain_cow;

/// Fast non-cryptographic hasher (FxHash) for local domain-list deduplication.
#[derive(Default)]
pub(super) struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut hash = self.0;
        while bytes.len() >= 8 {
            let word = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            hash = (hash.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
        }
        self.0 = hash;
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

const SKIP_HOSTS: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "local",
    "broadcasthost",
    "0.0.0.0",
];

#[inline]
fn is_skip_host(host: &str) -> bool {
    matches!(host.as_bytes().first(), Some(b'l' | b'b' | b'0')) && SKIP_HOSTS.contains(&host)
}

fn is_ip_token(tok: &str) -> bool {
    matches!(tok, "0.0.0.0" | "127.0.0.1" | "::1" | "::") || tok.parse::<std::net::IpAddr>().is_ok()
}

fn insert_unique<'a>(
    d: Cow<'a, str>,
    seen: &mut HashSet<Cow<'a, str>, BuildHasherDefault<FastHasher>>,
    out: &mut Vec<String>,
) {
    match d {
        Cow::Borrowed(s) => {
            if seen.insert(Cow::Borrowed(s)) {
                out.push(s.to_owned());
            }
        }
        Cow::Owned(s) => {
            if !seen.contains(s.as_str()) {
                seen.insert(Cow::Owned(s.clone()));
                out.push(s);
            }
        }
    }
}

struct ScanOptions {
    strip_bom: bool,
    skip_allow_lines: bool,
}

fn scan_domain_tokens<'a, F>(mut tokens: impl Iterator<Item = &'a str>, mut on_token: F) -> bool
where
    F: FnMut(&'a str) -> bool,
{
    let Some(first) = tokens.next() else {
        return false;
    };
    let second = tokens.next();
    let skip_first = second.is_some() && is_ip_token(first);
    let mut any = false;
    for tok in (!skip_first)
        .then_some(first)
        .into_iter()
        .chain(second)
        .chain(tokens)
    {
        if on_token(tok) {
            any = true;
        }
    }
    any
}

fn scan_domain_lines<'a, F>(text: &'a str, opts: ScanOptions, mut on_token: F) -> usize
where
    F: FnMut(&'a str) -> bool,
{
    let text = if opts.strip_bom {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else {
        text
    };
    let mut skipped = 0;
    for raw in text.lines() {
        let before_comment = match raw.find('#') {
            Some(i) => &raw[..i],
            None => raw,
        };
        let is_ascii = before_comment.is_ascii();
        let line = if is_ascii {
            before_comment.trim_ascii()
        } else {
            before_comment.trim()
        };
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        // Allow-list rules ("@@||…") are not blocks when line-level allow skipping is enabled.
        if opts.skip_allow_lines && line.starts_with("@@") {
            skipped += 1;
            continue;
        }
        let any = if is_ascii {
            scan_domain_tokens(line.split_ascii_whitespace(), &mut on_token)
        } else {
            scan_domain_tokens(line.split_whitespace(), &mut on_token)
        };
        if !any {
            skipped += 1;
        }
    }
    skipped
}

/// Parse a domain list in any common format and return the valid, unique
/// domains plus the number of non-empty lines that couldn't be used.
///
/// Understands plain domains, hosts files (`0.0.0.0 example.com`),
/// adblock rules (`||example.com^`), wildcards and URLs. Comments starting
/// with `#` or `!` are ignored.
pub fn parse_domain_list(text: &str) -> (Vec<String>, usize) {
    let est_cap = text.len() / 48;
    let mut seen: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_capacity_and_hasher(est_cap, BuildHasherDefault::default());
    let mut out = Vec::with_capacity(est_cap);
    let skipped = scan_domain_lines(
        text,
        ScanOptions {
            strip_bom: false,
            skip_allow_lines: true,
        },
        |tok| {
            // "||example.com^$third-party" -> "example.com"
            let t = match tok.find('$') {
                Some(i) => &tok[..i],
                None => tok,
            }
            .trim_start_matches("||")
            .trim_end_matches('^');
            if t.is_empty() || is_skip_host(t) {
                return false;
            }
            if let Ok(d) = normalize_domain_cow(t) {
                insert_unique(d, &mut seen, &mut out);
                true
            } else {
                false
            }
        },
    );
    (out, skipped)
}

/// Result of parsing a domain list that may include website exceptions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDomainList {
    pub domains: Vec<String>,
    pub exceptions: Vec<String>,
    pub skipped: usize,
}

/// Normalize a single domain token while rejecting regexes, wildcards other than
/// leading `*.`, non-HTTP(S) schemes, and non-root URL paths or query strings.
pub(super) fn normalize_strict_domain<'a>(
    raw: &'a str,
    allow_adblock: bool,
) -> Option<Cow<'a, str>> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }

    if allow_adblock && (s.starts_with("||") || s.contains('^')) {
        if let Some(i) = s.find('$') {
            s = &s[..i];
        }
        s = s.trim_start_matches("||").trim_end_matches('^');
    }

    if s.is_empty() {
        return None;
    }

    // Reject regexes like `/pattern/` or `~regex`.
    if (s.starts_with('/') && s.ends_with('/') && s.len() >= 2) || s.starts_with('~') {
        return None;
    }

    // Strip http:// or https://; reject other schemes (e.g. chrome://, file://).
    if let Some(i) = s.find("://") {
        let scheme = &s[..i];
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        s = &s[i + 3..];
    }

    // Reject query strings and fragments.
    if s.contains('?') || s.contains('#') {
        return None;
    }

    // Reject non-root URL paths (e.g. `youtube.com/shorts` or `reddit.com/r/rust`).
    if let Some(i) = s.find('/') {
        let path = &s[i + 1..];
        if !path.is_empty() {
            return None;
        }
        s = &s[..i];
    }

    // Strip leading `*.` subdomain wildcards; reject any remaining `*` or regex metacharacters.
    while let Some(rest) = s.strip_prefix("*.") {
        s = rest;
    }
    if s.is_empty()
        || s.bytes().any(|b| {
            matches!(
                b,
                b'*' | b'[' | b']' | b'(' | b')' | b'{' | b'}' | b'\\' | b'^' | b'$' | b'+' | b'|'
            )
        })
    {
        return None;
    }

    if is_skip_host(s) {
        return None;
    }

    normalize_domain_cow(s).ok()
}

/// Parse a domain list in any common format including Cold Turkey `@@`
/// exceptions and LeechBlock `+domain` exceptions.
///
/// Understands plain domains, hosts files (`0.0.0.0 example.com`),
/// adblock rules (`||example.com^`), wildcards (`*.example.com`),
/// root URLs (`https://example.com/`), Cold Turkey `@@` allow-list rules,
/// and LeechBlock `+domain` exceptions. Comments starting with `#` or `!`
/// and `[Adblock ...]` headers are ignored. Unsupported rules such as
/// regexes and non-root URL paths are skipped and counted in `skipped`.
pub fn parse_domain_list_with_exceptions(text: &str) -> ParsedDomainList {
    let est_cap = text.len() / 48;
    let mut seen_domains: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_capacity_and_hasher(est_cap, BuildHasherDefault::default());
    let mut seen_exceptions: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut domains = Vec::with_capacity(est_cap);
    let mut exceptions = Vec::new();

    let skipped = scan_domain_lines(
        text,
        ScanOptions {
            strip_bom: true,
            skip_allow_lines: false,
        },
        |tok| {
            let (is_exception, raw) = if let Some(rest) = tok.strip_prefix("@@") {
                (true, rest)
            } else if let Some(rest) = tok.strip_prefix('+') {
                (true, rest)
            } else {
                (false, tok)
            };
            if let Some(d) = normalize_strict_domain(raw, true) {
                if is_exception {
                    insert_unique(d, &mut seen_exceptions, &mut exceptions);
                } else {
                    insert_unique(d, &mut seen_domains, &mut domains);
                }
                true
            } else {
                false
            }
        },
    );

    ParsedDomainList {
        domains,
        exceptions,
        skipped,
    }
}
