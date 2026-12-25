use std::borrow::{Borrow, Cow};
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasher, Hash};

use super::{
    ValidationError, collapse_stars, has_pattern_syntax, invalid, strip_web_scheme,
    wildcard_matches,
};

/// Whether `domain` equals `rule` or is a subdomain of `rule` (both lowercase
/// bare hostnames).
pub fn domain_matches(domain: &str, rule: &str) -> bool {
    let prefix = domain.strip_suffix(rule);
    prefix.is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
}

/// Lookup set of domain rules used by [`domain_matches_set`].
pub trait DomainSet {
    fn contains_domain(&self, domain: &str) -> bool;
}

impl<T: Borrow<str> + Eq + Hash, S: BuildHasher> DomainSet for HashSet<T, S> {
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

impl<T: Borrow<str> + Ord> DomainSet for BTreeSet<T> {
    fn contains_domain(&self, domain: &str) -> bool {
        self.contains(domain)
    }
}

/// A domain and the ones it's a subdomain of.
pub fn domain_suffixes(domain: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(domain), |domain| Some(domain.split_once('.')?.1))
}

/// Whether `domain` matches any domain of `set`, as [`domain_matches`].
pub fn domain_matches_set<S: DomainSet + ?Sized>(domain: &str, set: &S) -> bool {
    domain_suffixes(domain).any(|domain| set.contains_domain(domain))
}

/// The host of a URL's part before the path: without `user@`, `:port`, dots
/// around it and leading `*.`.
fn strip_authority_host(authority: &str) -> &str {
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    host.trim_matches('.').trim_start_matches("*.")
}

/// Removes `www.`, but not from `www.com`.
fn strip_www_prefix(host: &str) -> &str {
    match host.split_at_checked(4) {
        Some((www, rest)) if www.eq_ignore_ascii_case("www.") && rest.contains('.') => rest,
        _ => host,
    }
}

/// Normalize and validate a website domain, borrowing directly from `raw`
/// when the normalized hostname is already lowercase ASCII.
pub(crate) fn normalize_domain_cow(raw: &str) -> Result<Cow<'_, str>, ValidationError> {
    let url = raw.trim();
    let host = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = host.split(['/', '?', '#']).next().unwrap_or_default();
    let host = strip_www_prefix(strip_authority_host(host));
    let is_label = |label: &str| {
        let mut bytes = label.bytes();
        (1..=63).contains(&label.len())
            && !(label.starts_with('-') || label.ends_with('-'))
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let tld_ok = host
        .rsplit_once('.')
        .is_some_and(|(_, tld)| tld.len() >= 2 && !tld.bytes().all(|b| b.is_ascii_digit()));
    if host.len() > 253 || !tld_ok || !host.split('.').all(is_label) {
        return invalid(format!("“{url}” is not a valid website"));
    }
    Ok(if host.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(host.to_ascii_lowercase())
    } else {
        Cow::Borrowed(host)
    })
}

/// Maximum byte length of a normalized website rule (domain + optional path/query).
pub const MAX_WEBSITE_RULE_LEN: usize = 2048;

/// The domain of a normalized website rule, and its path with query if it has
/// one, which starts with `/`.
pub fn website_rule_parts(rule: &str) -> (&str, Option<&str>) {
    match rule.find('/') {
        Some(i) => (&rule[..i], Some(&rule[i..])),
        None => (rule, None),
    }
}

/// The domain of a normalized website rule.
pub fn website_rule_host(rule: &str) -> &str {
    website_rule_parts(rule).0
}

/// Whether `rule` is a whole domain, without a path.
pub fn is_bare_domain_rule(rule: &str) -> bool {
    !rule.contains('/')
}

/// Whether `rule` has a path, which may have wildcards. Only browsers can
/// enforce these.
pub fn is_path_or_wildcard_rule(rule: &str) -> bool {
    rule.contains('/')
}

/// Whether `rule` contains a wildcard `*`.
pub fn website_rule_has_wildcard(rule: &str) -> bool {
    rule.contains('*')
}

/// Whether the path rule `broader` is for everything that `narrower` is. Path
/// rules are for all paths that start with them, like in browser policies.
fn path_covers(broader: &str, narrower: &str) -> bool {
    wildcard_matches(narrower.as_bytes(), broader.as_bytes(), &b'*', true)
}

/// Whether two path rules can both be for the same path.
fn paths_overlap(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|path| format!("{path}*").into_bytes());
    // Whether the start of `a` that was looked at and the first `j` bytes of
    // `b` can both be for the same text.
    let mut fits = vec![false; b.len() + 1];
    fits[0] = true;
    for j in 0..b.len() {
        fits[j + 1] = fits[j] && b[j] == b'*';
    }
    for x in a {
        let mut before = fits[0];
        fits[0] &= x == b'*';
        for (j, &y) in b.iter().enumerate() {
            let without_x = fits[j + 1];
            fits[j + 1] = if x == b'*' || y == b'*' {
                without_x || fits[j]
            } else {
                before && x == y
            };
            before = without_x;
        }
    }
    fits[b.len()]
}

/// Whether the website rule `broader` blocks everything that `narrower` does:
/// a domain covers itself, its subdomains and all their paths, a path rule
/// only path rules.
pub fn website_rule_covered_by(narrower: &str, broader: &str) -> bool {
    let (narrower_host, narrower) = website_rule_parts(narrower);
    let (broader_host, broader) = website_rule_parts(broader);
    domain_matches(narrower_host, broader_host)
        && match (narrower, broader) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(narrower), Some(broader)) => path_covers(broader, narrower),
        }
}

/// The paths of two rules, if one's domain is the other's or a subdomain of it.
fn related_paths<'a>(a: &'a str, b: &'a str) -> Option<(Option<&'a str>, Option<&'a str>)> {
    let ((a_host, a), (b_host, b)) = (website_rule_parts(a), website_rule_parts(b));
    (domain_matches(a_host, b_host) || domain_matches(b_host, a_host)).then_some((a, b))
}

/// Whether two normalized website rules can both be for the same address.
pub fn website_rule_overlaps(a: &str, b: &str) -> bool {
    related_paths(a, b).is_some_and(|paths| match paths {
        (Some(a), Some(b)) => paths_overlap(a, b),
        _ => true,
    })
}

/// Whether `denied` blocks a part of what `candidate` is for. Rules that block
/// all of it don't count (see [`website_rule_covered_by`]): those are what
/// exceptions are for.
pub fn website_rule_has_narrower_conflict(candidate: &str, denied: &str) -> bool {
    related_paths(candidate, denied).is_some_and(|paths| match paths {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(candidate), Some(denied)) => {
            path_covers(candidate, denied)
                || !path_covers(denied, candidate) && paths_overlap(candidate, denied)
        }
    })
}

/// Normalize and validate a website rule: a bare domain (e.g. `reddit.com`),
/// a URL path prefix (e.g. `youtube.com/shorts`, `youtube.com/@mitocw`), or a
/// simple path wildcard (e.g. `reddit.com/r/*/top`).
///
/// What Firefox and Chromium can't filter is refused: fragments (`#...`),
/// wildcards in the domain other than a leading `*.`, and other pattern syntax.
pub fn normalize_website_rule(raw: &str) -> Result<String, ValidationError> {
    let rule = raw.trim();
    let refuse = |problem: &str| invalid(format!("“{rule}” {problem}"));
    if rule.len() > MAX_WEBSITE_RULE_LEN {
        return refuse(&format!(
            "is too long (maximum {MAX_WEBSITE_RULE_LEN} characters)"
        ));
    }
    if rule.contains(|c: char| c.is_ascii_control() || c.is_ascii_whitespace()) {
        return refuse("is not a valid website");
    }
    let url = strip_web_scheme(rule)?;
    if url.contains('#') {
        return refuse(
            "contains a URL fragment (#...), which browsers cannot filter; remove the # fragment",
        );
    }
    let (host, rest) = url.split_at(url.find(['/', '?']).unwrap_or(url.len()));
    let host = strip_authority_host(host);
    if host.contains('*') {
        return refuse(
            "uses unsupported wildcard syntax in the domain; wildcards (*) are only supported in \
             the URL path (e.g. reddit.com/r/*/top)",
        );
    }
    let Ok(host) = normalize_domain_cow(strip_www_prefix(host)) else {
        return refuse("is not a valid website");
    };
    if has_pattern_syntax(rest) {
        return refuse(
            "uses unsupported wildcard syntax; only “*” wildcards are supported in URL paths \
             (e.g. reddit.com/r/*/top)",
        );
    }
    let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
    let mut path = collapse_stars(&format!("/{path}"));
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    if query.is_empty() {
        // `/` and `/*` are the whole domain.
        path.truncate(path.trim_end_matches('/').len());
        if path == "/*" {
            path.clear();
        }
    }
    Ok(format!("{host}{path}{}", collapse_stars(query)))
}
