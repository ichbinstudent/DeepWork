mod app_and_title;
mod block_page;
mod config;
mod linux_allow;
mod protected;
mod url_pattern;
mod usage_limit;
mod weakening;
mod website;

pub use app_and_title::*;
pub use block_page::*;
pub use config::*;
pub use linux_allow::*;
pub use protected::*;
pub use url_pattern::*;
pub use usage_limit::*;
pub use weakening::*;
pub use website::*;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux_allow::{verify_flatpak_app_under, verify_snap_app_under};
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

/// Iterative two-pointer wildcard matcher where `star` matches zero or more
/// elements of `text`.
fn wildcard_matches<T: PartialEq>(text: &[T], pattern: &[T], star: T) -> bool {
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < pattern.len() && pattern[pi] == star {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < pattern.len() && pattern[pi] == text[ti] {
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
    while pi < pattern.len() && pattern[pi] == star {
        pi += 1;
    }
    pi == pattern.len()
}
