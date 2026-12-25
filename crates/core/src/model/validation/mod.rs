mod app_and_title;
mod block_page;
mod config;
mod linux_allow;
mod protected;
#[cfg(target_os = "linux")]
mod snap_yaml;
mod url_pattern;
mod usage_limit;
mod weakening;
mod website;

pub use app_and_title::*;
pub use block_page::*;
pub use config::*;
pub use linux_allow::*;
pub use protected::*;
#[cfg(target_os = "linux")]
pub use snap_yaml::*;
pub use url_pattern::*;
pub use usage_limit::*;
pub use weakening::*;
pub use website::*;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux_allow::Installed;
pub(crate) use protected::is_shell_package;
pub(crate) use website::normalize_domain_cow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValidationError {}

pub(super) fn invalid<T>(msg: impl Into<String>) -> Result<T, ValidationError> {
    Err(ValidationError(msg.into()))
}

/// Whether `text` fits `pattern`, where `star` stands for any number of
/// elements; with `prefix`, whether it starts with something that does.
fn wildcard_matches<T: PartialEq>(text: &[T], pattern: &[T], star: &T, prefix: bool) -> bool {
    let (mut t, mut p) = (0, 0);
    // Where to go on if what follows the last star doesn't fit.
    let mut retry = None;
    while t < text.len() {
        if prefix && p == pattern.len() {
            return true;
        }
        if pattern.get(p) == Some(star) {
            p += 1;
            retry = Some((t, p));
        } else if pattern.get(p) == Some(&text[t]) {
            (t, p) = (t + 1, p + 1);
        } else if let Some((from, after_star)) = &mut retry {
            *from += 1;
            (t, p) = (*from, *after_star);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| c == star)
}

/// Several `*` in a row mean the same as one.
fn collapse_stars(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    for c in pattern.chars() {
        if c != '*' || !out.ends_with('*') {
            out.push(c);
        }
    }
    out
}

/// Characters of regular expressions and globs, which the wildcard rules of
/// browsers don't know.
fn has_pattern_syntax(rule: &str) -> bool {
    rule.contains(['[', ']', '{', '}', '\\', '^', '|', '<', '>', '"', '`'])
}

/// `url` without `http://`, `https://` or `*://`, if there is a scheme.
fn strip_web_scheme(url: &str) -> Result<&str, ValidationError> {
    match url.split_once("://") {
        Some((scheme, rest)) if !scheme.contains(['/', '?', '#']) => {
            if !["http", "https", "*"]
                .iter()
                .any(|s| scheme.eq_ignore_ascii_case(s))
            {
                return invalid(format!(
                    "“{url}” uses an unsupported URL scheme; use http://, https://, or omit the \
                     scheme"
                ));
            }
            Ok(rest)
        }
        _ => Ok(url),
    }
}
