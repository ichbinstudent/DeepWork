//! Line-based domain list parsing and shared domain normalization helpers.

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

use crate::model::{normalize_domain_cow, normalize_website_rule, website_rule_host};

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

fn is_ip_token(tok: &str) -> bool {
    matches!(tok, "0.0.0.0" | "127.0.0.1" | "::1" | "::") || tok.parse::<std::net::IpAddr>().is_ok()
}

fn process_line_tokens<'a, I: Iterator<Item = &'a str>>(
    mut tokens: I,
    seen: &mut HashSet<Cow<'a, str>, BuildHasherDefault<FastHasher>>,
    out: &mut Vec<String>,
) -> bool {
    const SKIP: &[&str] = &[
        "localhost",
        "localhost.localdomain",
        "local",
        "broadcasthost",
        "0.0.0.0",
    ];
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
        // "||example.com^$third-party" -> "example.com"
        let t = match tok.find('$') {
            Some(i) => &tok[..i],
            None => tok,
        }
        .trim_start_matches("||")
        .trim_end_matches('^');
        if t.is_empty() || (matches!(t.as_bytes()[0], b'l' | b'b' | b'0') && SKIP.contains(&t)) {
            continue;
        }
        if let Ok(d) = normalize_domain_cow(t) {
            any = true;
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
    }
    any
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
        // Allow-list rules ("@@||…") are not blocks.
        if line.starts_with("@@") {
            skipped += 1;
            continue;
        }
        let any = if is_ascii {
            process_line_tokens(line.split_ascii_whitespace(), &mut seen, &mut out)
        } else {
            process_line_tokens(line.split_whitespace(), &mut seen, &mut out)
        };
        if !any {
            skipped += 1;
        }
    }
    (out, skipped)
}

/// Result of parsing a domain list that may include website exceptions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDomainList {
    pub domains: Vec<String>,
    pub exceptions: Vec<String>,
    pub skipped: usize,
    pub ignored_window_titles: usize,
    pub ignored_apps: usize,
    pub ignored_usage_limits: usize,
}

const SKIP_HOSTS: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "local",
    "broadcasthost",
    "0.0.0.0",
];

fn is_local_hostname(host: &str) -> bool {
    SKIP_HOSTS.contains(&host)
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".localdomain")
}

fn strip_inline_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return &raw[..i];
        }
    }
    raw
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

/// Normalize a single website rule token via [`normalize_website_rule`],
/// accepting bare domains, URL path prefixes, simple path wildcards, and
/// supported query strings while rejecting regexes, URL fragments, non-HTTP(S)
/// schemes, and local hostnames.
pub(super) fn normalize_import_website_rule(raw: &str, allow_adblock: bool) -> Option<String> {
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

    let rule = normalize_website_rule(s).ok()?;
    if is_local_hostname(website_rule_host(&rule)) {
        return None;
    }

    Some(rule)
}

fn process_line_tokens_with_exceptions<'a, I: Iterator<Item = &'a str>>(
    mut tokens: I,
    seen_domains: &mut HashSet<Cow<'a, str>, BuildHasherDefault<FastHasher>>,
    domains: &mut Vec<String>,
    seen_exceptions: &mut HashSet<Cow<'a, str>, BuildHasherDefault<FastHasher>>,
    exceptions: &mut Vec<String>,
) -> bool {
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
        let (is_exception, raw) = if let Some(rest) = tok.strip_prefix("@@") {
            (true, rest)
        } else if let Some(rest) = tok.strip_prefix('+') {
            (true, rest)
        } else {
            (false, tok)
        };
        if let Some(rule) = normalize_import_website_rule(raw, true) {
            any = true;
            let entry = Cow::Owned(rule);
            if is_exception {
                insert_unique(entry, seen_exceptions, exceptions);
            } else {
                insert_unique(entry, seen_domains, domains);
            }
        }
    }
    any
}

/// Parse a website list in any common format including Cold Turkey `@@`
/// exceptions and LeechBlock `+domain` exceptions.
///
/// Understands plain domains, hosts files (`0.0.0.0 example.com`),
/// adblock rules (`||example.com^`), wildcards (`*.example.com`),
/// URL path prefixes (`youtube.com/shorts`), simple path wildcards
/// (`reddit.com/r/*`), supported query strings, Cold Turkey `@@` allow-list
/// rules, and LeechBlock `+domain` exceptions. Comments starting with `#` or
/// `!` and `[Adblock ...]` headers are ignored. Unsupported rules such as
/// regexes, URL fragments, non-HTTP(S) schemes, and local hostnames are
/// skipped and counted in `skipped`.
pub fn parse_domain_list_with_exceptions(text: &str) -> ParsedDomainList {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let est_cap = text.len() / 48;
    let mut seen_domains: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_capacity_and_hasher(est_cap, BuildHasherDefault::default());
    let mut seen_exceptions: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut domains = Vec::with_capacity(est_cap);
    let mut exceptions = Vec::new();
    let mut skipped = 0;

    for raw in text.lines() {
        let before_comment = strip_inline_comment(raw);
        let is_ascii = before_comment.is_ascii();
        let line = if is_ascii {
            before_comment.trim_ascii()
        } else {
            before_comment.trim()
        };
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        let any = if is_ascii {
            process_line_tokens_with_exceptions(
                line.split_ascii_whitespace(),
                &mut seen_domains,
                &mut domains,
                &mut seen_exceptions,
                &mut exceptions,
            )
        } else {
            process_line_tokens_with_exceptions(
                line.split_whitespace(),
                &mut seen_domains,
                &mut domains,
                &mut seen_exceptions,
                &mut exceptions,
            )
        };
        if !any {
            skipped += 1;
        }
    }

    ParsedDomainList {
        domains,
        exceptions,
        skipped,
        ..ParsedDomainList::default()
    }
}
