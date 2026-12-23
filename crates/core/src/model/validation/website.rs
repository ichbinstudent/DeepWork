use std::borrow::{Borrow, Cow};
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasher, Hash};

use super::{ValidationError, invalid};

/// Whether `domain` equals `rule` or is a subdomain of `rule` (both lowercase
/// bare hostnames).
pub fn domain_matches(domain: &str, rule: &str) -> bool {
    domain == rule
        || domain
            .strip_suffix(rule)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Lookup set of domain rules used by [`domain_matches_set`].
pub trait DomainSet {
    fn contains_domain(&self, domain: &str) -> bool;
}

impl<T: Borrow<str> + Eq + Hash, S: BuildHasher> DomainSet for HashSet<T, S> {
    #[inline]
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

impl<T: Borrow<str> + Ord> DomainSet for BTreeSet<T> {
    #[inline]
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

/// Whether `set` contains `domain` or any dot-delimited parent suffix of
/// `domain`, matching the exact semantics of [`domain_matches`].
#[inline]
pub fn domain_matches_set<S: DomainSet + ?Sized>(domain: &str, set: &S) -> bool {
    let mut s = domain;
    loop {
        if set.contains_domain(s) {
            return true;
        }
        match s.find('.') {
            Some(i) => s = &s[i + 1..],
            None => return false,
        }
    }
}

/// Single-pass validator for already-normalized lowercase ASCII hostnames
/// without URL syntax, wildcards, leading/trailing dots, or `www.` prefix.
#[inline]
fn is_plain_lowercase_domain(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 4 || bytes.len() > 253 || bytes.starts_with(b"www.") {
        return false;
    }
    let (mut label_len, mut label_count, mut label_all_digits, mut prev) =
        (0usize, 0usize, true, b'.');
    for &b in bytes {
        match b {
            b'.' => {
                if label_len == 0 || label_len > 63 || prev == b'-' {
                    return false;
                }
                label_count += 1;
                label_len = 0;
                label_all_digits = true;
            }
            b'a'..=b'z' => {
                label_len += 1;
                label_all_digits = false;
            }
            b'0'..=b'9' => label_len += 1,
            b'-' if label_len > 0 => {
                label_len += 1;
                label_all_digits = false;
            }
            _ => return false,
        }
        prev = b;
    }
    label_count >= 1 && (2..=63).contains(&label_len) && prev != b'-' && !label_all_digits
}

/// Strip userinfo (`user@`), port (`:port`), leading/trailing dots, and
/// leading `*.` wildcards from a URL authority.
fn strip_authority_host(authority: &str) -> &str {
    let mut host = authority;
    if let Some(i) = host.rfind('@') {
        host = &host[i + 1..];
    }
    if let Some(i) = host.find(':') {
        host = &host[..i];
    }
    host = host.trim_matches('.');
    while let Some(rest) = host.strip_prefix("*.") {
        host = rest;
    }
    host
}

/// Strip a leading case-insensitive `www.` prefix when at least two dots
/// remain (so `www.com` is left intact).
fn strip_www_prefix(host: &str) -> &str {
    if host
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
        && host.bytes().filter(|&b| b == b'.').count() >= 2
    {
        &host[4..]
    } else {
        host
    }
}

/// Normalize and validate a website domain, borrowing directly from `raw`
/// when the normalized hostname is already lowercase ASCII.
pub(crate) fn normalize_domain_cow(raw: &str) -> Result<Cow<'_, str>, ValidationError> {
    if is_plain_lowercase_domain(raw) {
        return Ok(Cow::Borrowed(raw));
    }
    let trimmed = raw.trim();
    if is_plain_lowercase_domain(trimmed) {
        return Ok(Cow::Borrowed(trimmed));
    }
    let mut s = trimmed;
    if let Some(i) = s.find("://") {
        s = &s[i + 3..];
    }
    if let Some(i) = s.find(['/', '?', '#']) {
        s = &s[..i];
    }
    s = strip_www_prefix(strip_authority_host(s));

    let invalid_site = || invalid(format!("“{trimmed}” is not a valid website"));
    if s.len() > 253 {
        return invalid_site();
    }

    let (mut label_count, mut last_label, mut has_upper) = (0usize, "", false);
    for label in s.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || bytes[0] == b'-'
            || bytes[bytes.len() - 1] == b'-'
        {
            return invalid_site();
        }
        for &b in bytes {
            if b.is_ascii_uppercase() {
                has_upper = true;
            } else if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return invalid_site();
            }
        }
        label_count += 1;
        last_label = label;
    }

    let tld_ok = last_label.len() >= 2 && !last_label.bytes().all(|b| b.is_ascii_digit());
    if label_count < 2 || !tld_ok {
        return invalid_site();
    }
    if has_upper {
        Ok(Cow::Owned(s.to_ascii_lowercase()))
    } else {
        Ok(Cow::Borrowed(s))
    }
}

pub fn normalize_domain(raw: &str) -> Result<String, ValidationError> {
    normalize_domain_cow(raw).map(Cow::into_owned)
}

/// Maximum byte length of a normalized website rule (domain + optional path/query).
pub const MAX_WEBSITE_RULE_LEN: usize = 2048;

/// Split a normalized website rule into `(host, optional_path_and_query)`.
///
/// Bare domains return `(rule, None)`. Path or wildcard rules return
/// `(host, Some("/..."))`.
#[inline]
pub fn website_rule_parts(rule: &str) -> (&str, Option<&str>) {
    match rule.find('/') {
        Some(i) => (&rule[..i], Some(&rule[i..])),
        None => (rule, None),
    }
}

/// Return the normalized lowercase host portion of a website rule.
#[inline]
pub fn website_rule_host(rule: &str) -> &str {
    website_rule_parts(rule).0
}

/// Whether `rule` is a bare domain (no URL path or wildcard component).
#[inline]
pub fn is_bare_domain_rule(rule: &str) -> bool {
    !rule.contains('/')
}

/// Whether `rule` specifies a URL path or wildcard pattern (browser-scoped).
#[inline]
pub fn is_path_or_wildcard_rule(rule: &str) -> bool {
    rule.contains('/')
}

/// Whether `rule` contains a wildcard `*`.
#[inline]
pub fn website_rule_has_wildcard(rule: &str) -> bool {
    rule.contains('*')
}

/// Iterative two-pointer wildcard matcher with an implicit trailing `*`
/// (returns `true` once `pattern` has been fully matched against a prefix of
/// `text`).
fn wildcard_prefix_matches(text: &[u8], pattern: &[u8]) -> bool {
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi == pattern.len() {
            return true;
        }
        if pattern[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pattern[pi] == text[ti] {
            ti += 1;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == b'*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// Prefix-aware wildcard check: returns true if `broader_path` (with implicit
/// trailing `*`, matching Chromium URL filter and Firefox `WebsiteFilter`
/// `*://host/path*` prefix semantics) matches `narrower_path`.
fn path_pattern_covers(narrower_path: &str, broader_path: &str) -> bool {
    if narrower_path == broader_path {
        return true;
    }
    if !broader_path.contains('*') {
        return narrower_path.starts_with(broader_path);
    }
    wildcard_prefix_matches(narrower_path.as_bytes(), broader_path.as_bytes())
}

/// Whether two normalized URL path patterns (each with implicit trailing `*`,
/// matching Chromium URL filter and Firefox `WebsiteFilter` prefix semantics)
/// can match at least one common URL path.
fn path_patterns_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if !a.contains('*') && !b.contains('*') {
        return a.starts_with(b) || b.starts_with(a);
    }
    let a_owned;
    let pa = if a.ends_with('*') {
        a.as_bytes()
    } else {
        a_owned = format!("{a}*");
        a_owned.as_bytes()
    };
    let b_owned;
    let pb = if b.ends_with('*') {
        b.as_bytes()
    } else {
        b_owned = format!("{b}*");
        b_owned.as_bytes()
    };
    let m = pa.len();
    let n = pb.len();
    let mut prev = vec![false; n + 1];
    let mut curr = vec![false; n + 1];
    prev[0] = true;
    for j in 1..=n {
        prev[j] = prev[j - 1] && pb[j - 1] == b'*';
    }
    for i in 1..=m {
        curr[0] = prev[0] && pa[i - 1] == b'*';
        for j in 1..=n {
            curr[j] = if pa[i - 1] == b'*' || pb[j - 1] == b'*' {
                prev[j] || curr[j - 1]
            } else {
                prev[j - 1] && pa[i - 1] == pb[j - 1]
            };
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

/// Whether `narrower` is completely covered by `broader` (both normalized
/// website rules).
///
/// - A bare domain covers itself, all subdomains, and all paths on them.
/// - A path rule never covers a bare domain.
/// - A path rule covers another path rule on the same or subdomain host when
///   its path prefix/wildcard matches.
pub fn website_rule_covered_by(narrower: &str, broader: &str) -> bool {
    let (n_host, n_path) = website_rule_parts(narrower);
    let (b_host, b_path) = website_rule_parts(broader);
    if !domain_matches(n_host, b_host) {
        return false;
    }
    match (n_path, b_path) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(np), Some(bp)) => path_pattern_covers(np, bp),
    }
}

/// Whether two normalized website rules can match at least one common URL
/// (overlapping hosts and overlapping paths).
pub fn website_rule_overlaps(a: &str, b: &str) -> bool {
    let (a_host, a_path) = website_rule_parts(a);
    let (b_host, b_path) = website_rule_parts(b);
    if !(domain_matches(a_host, b_host) || domain_matches(b_host, a_host)) {
        return false;
    }
    match (a_path, b_path) {
        (None, _) | (_, None) => true,
        (Some(ap), Some(bp)) => path_patterns_overlap(ap, bp),
    }
}

/// Whether `denied` targets `candidate`'s host (or a parent/subdomain of it)
/// with a narrower, equal, or cross-overlapping wildcard URL path than
/// `candidate`.
///
/// Returns `false` when `denied` is a bare domain or a strictly broader path
/// covering `candidate` (those are handled by [`website_rule_covered_by`], or
/// are intentional parent blocks for block-mode path exceptions).
pub fn website_rule_has_narrower_conflict(candidate: &str, denied: &str) -> bool {
    let (c_host, c_path) = website_rule_parts(candidate);
    let (d_host, d_path) = website_rule_parts(denied);
    if !(domain_matches(c_host, d_host) || domain_matches(d_host, c_host)) {
        return false;
    }
    match (c_path, d_path) {
        // A bare-domain deny is never a narrower path rule.
        (_, None) => false,
        // Any path deny is strictly narrower than a bare-domain allow/exception.
        (None, Some(_)) => true,
        (Some(cp), Some(dp)) => {
            if path_pattern_covers(dp, cp) {
                true
            } else if path_pattern_covers(cp, dp) {
                false
            } else {
                path_patterns_overlap(cp, dp)
            }
        }
    }
}

fn strip_website_scheme(trimmed: &str) -> Result<&str, ValidationError> {
    let Some(i) = trimmed.find("://") else {
        return Ok(trimmed);
    };
    let scheme = &trimmed[..i];
    if scheme.contains(['/', '?', '#']) {
        return Ok(trimmed);
    }
    if !(scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme == "*")
    {
        return invalid(format!(
            "“{trimmed}” uses an unsupported URL scheme; use http://, https://, or omit the scheme"
        ));
    }
    Ok(&trimmed[i + 3..])
}

fn extract_website_host<'a>(
    authority: &'a str,
    trimmed: &str,
) -> Result<Cow<'a, str>, ValidationError> {
    let host = strip_authority_host(authority);
    if host.contains('*') {
        return invalid(format!(
            "“{trimmed}” uses unsupported wildcard syntax in the domain; wildcards (*) are only supported in the URL path (e.g. reddit.com/r/*/top)"
        ));
    }
    let host = strip_www_prefix(host);
    normalize_domain_cow(host)
        .map_err(|_| ValidationError(format!("“{trimmed}” is not a valid website")))
}

fn normalize_website_path(raw_path: &str, has_query: bool) -> String {
    // Collapse repeated `/` and consecutive `*` in the path portion, and ensure a leading `/`.
    let mut path = String::with_capacity(raw_path.len().max(1));
    path.push('/');
    for ch in raw_path.chars() {
        let prev = path.as_bytes().last().copied();
        if (ch == '/' && prev == Some(b'/')) || (ch == '*' && prev == Some(b'*')) {
            continue;
        }
        path.push(ch);
    }
    // Strip trailing `/` when there's a non-root path (and no query string).
    if !has_query && path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    path
}

fn normalize_website_query(query: &str) -> String {
    let mut norm_query = String::with_capacity(query.len());
    for ch in query.chars() {
        if ch == '*' && norm_query.ends_with('*') {
            continue;
        }
        norm_query.push(ch);
    }
    norm_query
}

fn normalize_website_rest(
    normalized_host: Cow<'_, str>,
    rest: &str,
    trimmed: &str,
) -> Result<String, ValidationError> {
    // Reject characters that indicate unsupported regex/glob syntax or invalid URLs.
    if rest.bytes().any(|b| {
        matches!(
            b,
            b'[' | b']' | b'{' | b'}' | b'\\' | b'^' | b'|' | b'<' | b'>' | b'"' | b'`'
        )
    }) {
        return invalid(format!(
            "“{trimmed}” uses unsupported wildcard syntax; only “*” wildcards are supported in URL paths (e.g. reddit.com/r/*/top)"
        ));
    }
    let (raw_path, raw_query) = match rest.find('?') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let path = normalize_website_path(raw_path, raw_query.is_some());
    if let Some(query) = raw_query {
        let norm_query = normalize_website_query(query);
        return Ok(format!("{normalized_host}{path}{norm_query}"));
    }
    // Root path `/` or `/*` covers the entire domain, so normalize to the bare domain.
    if path == "/" || path == "/*" {
        return Ok(normalized_host.into_owned());
    }
    Ok(format!("{normalized_host}{path}"))
}

/// Normalize and validate a website rule: a bare domain (e.g. `reddit.com`),
/// a URL path prefix (e.g. `youtube.com/shorts`, `youtube.com/@mitocw`), or a
/// simple path wildcard (e.g. `reddit.com/r/*/top`).
///
/// Rejects URL fragments (`#...`) and wildcard syntax that cannot be translated
/// reliably to Firefox `WebsiteFilter` match patterns (such as host wildcards
/// other than leading `*.` or regex/glob metacharacters like `[...]`, `{...}`).
pub fn normalize_website_rule(raw: &str) -> Result<String, ValidationError> {
    if is_plain_lowercase_domain(raw) {
        return Ok(raw.to_string());
    }
    let trimmed = raw.trim();
    if is_plain_lowercase_domain(trimmed) {
        return Ok(trimmed.to_string());
    }
    if trimmed.len() > MAX_WEBSITE_RULE_LEN {
        return invalid(format!(
            "“{trimmed}” is too long (maximum {MAX_WEBSITE_RULE_LEN} characters)"
        ));
    }
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return invalid(format!("“{trimmed}” is not a valid website"));
    }

    let s = strip_website_scheme(trimmed)?;
    if s.contains('#') {
        return invalid(format!(
            "“{trimmed}” contains a URL fragment (#...), which browsers cannot filter; remove the # fragment"
        ));
    }
    let (authority, rest) = match s.find(['/', '?']) {
        Some(i) => (&s[..i], Some(&s[i..])),
        None => (s, None),
    };
    let normalized_host = extract_website_host(authority, trimmed)?;
    match rest {
        Some(rest) => normalize_website_rest(normalized_host, rest, trimmed),
        None => Ok(normalized_host.into_owned()),
    }
}
