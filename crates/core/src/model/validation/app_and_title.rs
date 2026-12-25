use super::super::block::AppMode;
use super::linux_allow::CMD_PREFIX;
use super::protected::is_protected_process;
use super::{ValidationError, collapse_stars, invalid, wildcard_matches};

/// A rule for an app to block or, with [`AppMode::Allow`], to allow (system
/// processes may be allowed; they are never closed anyway).
pub fn normalize_app_rule(raw: &str, mode: AppMode) -> Result<String, ValidationError> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 4096 || s.contains(['\0', '\n']) {
        return invalid(format!("“{s}” is not a valid application"));
    }
    #[cfg(target_os = "linux")]
    if mode == AppMode::Allow {
        if super::linux_allow::parse_linux_allow_rule(s).is_none() {
            return invalid(format!(
                "“{s}”: allow-only rules on Linux must be canonical absolute executable paths {}",
                super::linux_allow::EXAMPLES
            ));
        }
        return Ok(s.to_string());
    }
    if let Some(needle) = s.strip_prefix(CMD_PREFIX).map(str::trim) {
        // Short substrings would match far too much.
        if needle.chars().count() < 6 {
            return invalid(format!(
                "“{s}”: a command-line rule needs at least 6 characters after “cmd:”"
            ));
        }
        return Ok(format!("{CMD_PREFIX}{needle}"));
    }
    // C:/Games/x.exe is C:\Games\x.exe.
    let path = s.get(1..3).is_some_and(|p| p == ":\\" || p == ":/");
    let s = if path {
        s.replace('/', "\\")
    } else {
        s.to_string()
    };
    if !s.starts_with('/') && s.contains('/') {
        return invalid(format!("“{s}” is not a valid application name"));
    }
    let base = s.rsplit(['/', '\\']).next().unwrap_or(&s);
    if mode == AppMode::Block && is_protected_process(base) {
        return invalid(format!("“{s}” is a system process and cannot be blocked"));
    }
    Ok(s)
}

/// Characters other than spaces and `*` that a window title pattern needs, so
/// that a short one can't lock people out of their desktop.
pub const MIN_WINDOW_TITLE_LEN: usize = 3;

/// Maximum character length of a single window title pattern.
pub const MAX_WINDOW_TITLE_CHARS: usize = 256;

/// Checks a window title pattern, and turns several `*` in a row into one.
pub fn normalize_window_title(raw: &str) -> Result<String, ValidationError> {
    let s = raw.trim();
    if s.is_empty() {
        return invalid("Window title pattern cannot be empty");
    }
    if s.chars().count() > MAX_WINDOW_TITLE_CHARS {
        return invalid(format!(
            "Window title pattern can be at most {MAX_WINDOW_TITLE_CHARS} characters"
        ));
    }
    if s.contains(['\0', '\n', '\r']) {
        return invalid("Window title pattern cannot contain control or newline characters");
    }
    let literal = s.chars().filter(|c| *c != '*' && !c.is_whitespace());
    if literal.count() < MIN_WINDOW_TITLE_LEN {
        return invalid(format!(
            "“{s}”: a window title pattern needs at least {MIN_WINDOW_TITLE_LEN} non-wildcard \
             characters"
        ));
    }
    Ok(collapse_stars(s))
}

/// Whether `pattern` is in `title`, ignoring case. If it has a `*`, which
/// stands for any text, it has to fit the whole title.
pub fn window_title_matches(title: &str, pattern: &str) -> bool {
    if title.is_empty() || pattern.is_empty() {
        return false;
    }
    let (title, pattern) = (title.to_lowercase(), pattern.to_lowercase());
    if !pattern.contains('*') {
        return title.contains(&pattern);
    }
    let [title, pattern] = [title, pattern].map(|text| text.chars().collect::<Vec<char>>());
    wildcard_matches(&title, &pattern, &'*', false)
}
