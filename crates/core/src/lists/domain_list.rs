//! Line-based domain list parsing and shared domain normalization helpers.

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, Hasher};

use crate::model::{
    is_regex_url_pattern, normalize_domain_cow, normalize_url_pattern_rule, normalize_website_rule,
    website_rule_host,
};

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

fn is_local_hostname(host: &str) -> bool {
    is_skip_host(host)
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".localdomain")
}

fn strip_inline_comment(raw: &str) -> &str {
    for (i, b) in raw.bytes().enumerate() {
        if b == b'#' && raw[..i].chars().next_back().is_none_or(char::is_whitespace) {
            return &raw[..i];
        }
    }
    raw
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
    whitespace_prefixed_comments: bool,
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
        let before_comment = if opts.whitespace_prefixed_comments {
            strip_inline_comment(raw)
        } else {
            match raw.find('#') {
                Some(i) => &raw[..i],
                None => raw,
            }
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
            whitespace_prefixed_comments: false,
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

/// Result of parsing a domain list that may include website exceptions and
/// extension-enforced URL patterns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDomainList {
    pub domains: Vec<String>,
    pub exceptions: Vec<String>,
    pub url_patterns: Vec<String>,
    pub url_pattern_exceptions: Vec<String>,
    pub skipped: usize,
    pub ignored_window_titles: usize,
    pub ignored_apps: usize,
    pub ignored_usage_limits: usize,
}

/// Classification of an imported website token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ImportedWebsiteRule {
    Website(String),
    UrlPattern(String),
}

/// Normalize a single website rule token via [`normalize_website_rule`],
/// accepting bare domains, URL path prefixes, simple path wildcards, and
/// supported query strings while rejecting regexes, URL fragments, non-HTTP(S)
/// schemes, and local hostnames.
pub(super) fn normalize_import_website_rule(raw: &str, allow_adblock: bool) -> Option<String> {
    match classify_import_website_rule(raw, allow_adblock) {
        Some(ImportedWebsiteRule::Website(rule)) => Some(rule),
        _ => None,
    }
}

/// Classify and normalize a single imported website rule token into either a
/// standard network/policy website rule or an extension-enforced URL pattern
/// (`/regex/`, `~regex`, or host-level keyword wildcard like `*gambling*`).
pub(super) fn classify_import_website_rule(
    raw: &str,
    allow_adblock: bool,
) -> Option<ImportedWebsiteRule> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }

    if is_regex_url_pattern(s) || s.starts_with('~') {
        return normalize_url_pattern_rule(s)
            .ok()
            .map(ImportedWebsiteRule::UrlPattern);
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

    if let Ok(rule) = normalize_website_rule(s) {
        if is_local_hostname(website_rule_host(&rule)) {
            return None;
        }
        return Some(ImportedWebsiteRule::Website(rule));
    }

    if s.contains('*') {
        return normalize_url_pattern_rule(s)
            .ok()
            .map(ImportedWebsiteRule::UrlPattern);
    }

    None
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
    let est_cap = text.len() / 48;
    let mut seen_domains: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_capacity_and_hasher(est_cap, BuildHasherDefault::default());
    let mut seen_exceptions: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut seen_url_patterns: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut seen_url_pattern_exceptions: HashSet<Cow<'_, str>, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut domains = Vec::with_capacity(est_cap);
    let mut exceptions = Vec::new();
    let mut url_patterns = Vec::new();
    let mut url_pattern_exceptions = Vec::new();

    let skipped = scan_domain_lines(
        text,
        ScanOptions {
            strip_bom: true,
            skip_allow_lines: false,
            whitespace_prefixed_comments: true,
        },
        |tok| {
            let (is_exception, raw) = if let Some(rest) = tok.strip_prefix("@@") {
                (true, rest)
            } else if let Some(rest) = tok.strip_prefix('+') {
                (true, rest)
            } else {
                (false, tok)
            };
            match classify_import_website_rule(raw, true) {
                Some(ImportedWebsiteRule::Website(rule)) => {
                    let entry = Cow::Owned(rule);
                    if is_exception {
                        insert_unique(entry, &mut seen_exceptions, &mut exceptions);
                    } else {
                        insert_unique(entry, &mut seen_domains, &mut domains);
                    }
                    true
                }
                Some(ImportedWebsiteRule::UrlPattern(pattern)) => {
                    let entry = Cow::Owned(pattern);
                    if is_exception {
                        insert_unique(
                            entry,
                            &mut seen_url_pattern_exceptions,
                            &mut url_pattern_exceptions,
                        );
                    } else {
                        insert_unique(entry, &mut seen_url_patterns, &mut url_patterns);
                    }
                    true
                }
                None => false,
            }
        },
    );

    ParsedDomainList {
        domains,
        exceptions,
        url_patterns,
        url_pattern_exceptions,
        skipped,
        ..ParsedDomainList::default()
    }
}
