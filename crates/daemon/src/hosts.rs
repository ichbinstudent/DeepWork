//! Managing a marked section of `/etc/hosts`.

use std::collections::BTreeSet;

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

/// The host names for `domains`, which come most important first (see
/// [`crate::state::Plan::priority`]): at most [`MAX_HOSTS_DOMAINS`] domains
/// are expanded, and the first [`FULL_EXPANSION_LIMIT`] get every common
/// subdomain. Domains added later go to the back, so they can't take
/// subdomains away from domains that were blocked already.
pub fn expand(domains: &[String]) -> BTreeSet<String> {
    domains
        .iter()
        .take(MAX_HOSTS_DOMAINS)
        .enumerate()
        .flat_map(|(i, d)| {
            let prefixes = if i < FULL_EXPANSION_LIMIT {
                PREFIXES
            } else {
                &PREFIXES[..2]
            };
            prefixes.iter().map(move |p| {
                if p.is_empty() {
                    d.clone()
                } else {
                    let mut s = String::with_capacity(p.len() + d.len());
                    s.push_str(p);
                    s.push_str(d);
                    s
                }
            })
        })
        .collect()
}

/// The hosts file's bytes as text, one character per byte (Latin-1), so
/// that [`to_bytes`] gives back exactly the same bytes, whatever the
/// encoding. Our own lines are ASCII.
pub fn from_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// The inverse of [`from_bytes`].
pub fn to_bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect()
}

/// Whether the file has our section.
pub fn has_section(content: &str) -> bool {
    content.lines().any(|l| l.trim_end() == BEGIN)
}

/// Remove our section from an existing hosts file.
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
pub fn render_section(domains: &[String], exact: &[&str]) -> String {
    if domains.is_empty() && exact.is_empty() {
        return String::new();
    }
    let mut all = expand(domains);
    all.extend(exact.iter().map(|h| (*h).to_string()));
    // Per host: "0.0.0.0 " (8) + host + "\n:: " (4) + host + "\n" (1).
    let entries_bytes: usize = all.iter().map(|h| 13 + 2 * h.len()).sum();
    let mut s = String::with_capacity(BEGIN.len() + 1 + entries_bytes + END.len() + 1);
    s.push_str(BEGIN);
    s.push('\n');
    for host in &all {
        s.push_str("0.0.0.0 ");
        s.push_str(host);
        s.push_str("\n:: ");
        s.push_str(host);
        s.push('\n');
    }
    s.push_str(END);
    s.push('\n');
    s
}

/// The full hosts file with any existing section replaced by `section`
/// (from [`render_section`], or empty to remove it).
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
#[cfg_attr(not(test), allow(dead_code))]
pub fn render(content: &str, domains: &[String], exact: &BTreeSet<String>) -> String {
    let exact_refs: Vec<&str> = exact.iter().map(String::as_str).collect();
    let section = render_section(domains, &exact_refs);
    apply_section(content, &section)
}

#[cfg(test)]
mod tests;
