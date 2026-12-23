use super::super::block::AppMode;
use super::linux_allow::CMD_PREFIX;
#[cfg(target_os = "linux")]
use super::linux_allow::parse_linux_allow_rule;
use super::protected::is_protected_process;
use super::{ValidationError, invalid, wildcard_matches};

/// A rule for an app to block. See [`normalize_app_rule`] for ones to allow.
pub fn normalize_app(raw: &str) -> Result<String, ValidationError> {
    normalize_app_rule(raw, AppMode::Block)
}

/// A rule for an app to block or, with [`AppMode::Allow`], to allow (system
/// processes may be allowed; they are never closed anyway).
pub fn normalize_app_rule(raw: &str, mode: AppMode) -> Result<String, ValidationError> {
    let s = raw.trim();
    #[cfg(target_os = "linux")]
    if mode == AppMode::Allow {
        if s.is_empty() || s.len() > 4096 || s.contains('\0') || s.contains('\n') {
            return invalid(format!("“{s}” is not a valid application"));
        }
        if parse_linux_allow_rule(s).is_none() {
            return invalid(format!(
                "“{s}”: allow-only rules on Linux must be canonical absolute executable paths (e.g. /usr/bin/firefox), system Flatpak IDs (e.g. flatpak:org.mozilla.firefox), or Snap IDs (e.g. snap:obsidian_obsidian)"
            ));
        }
        return Ok(s.to_string());
    }
    if let Some(needle) = s.strip_prefix(CMD_PREFIX) {
        let needle = needle.trim();
        // Short substrings would match far too much.
        if needle.chars().count() < 6 || needle.contains('\0') || needle.contains('\n') {
            return invalid(format!(
                "“{s}”: a command-line rule needs at least 6 characters after “cmd:”"
            ));
        }
        return Ok(format!("{CMD_PREFIX}{needle}"));
    }
    if s.is_empty() || s.len() > 4096 || s.contains('\0') || s.contains('\n') {
        return invalid(format!("“{s}” is not a valid application"));
    }
    // C:/Games/x.exe is C:\Games\x.exe.
    let path = s.get(1..3).is_some_and(|p| p == ":\\" || p == ":/");
    let s = &if path {
        s.replace('/', "\\")
    } else {
        s.to_string()
    };
    if !s.starts_with('/') && s.contains('/') {
        return invalid(format!("“{s}” is not a valid application name"));
    }
    let base = s.rsplit(['/', '\\']).next().unwrap_or(s);
    if mode == AppMode::Block && is_protected_process(base) {
        return invalid(format!("“{s}” is a system process and cannot be blocked"));
    }
    Ok(s.to_string())
}

/// Minimum number of non-wildcard, non-whitespace characters required in a
/// window-title pattern so bare wildcards or overly short patterns cannot
/// lock out the desktop.
pub const MIN_WINDOW_TITLE_LEN: usize = 3;

/// Maximum character length of a single window-title pattern.
pub const MAX_WINDOW_TITLE_CHARS: usize = 256;

/// Normalize and validate a wildcard window-title pattern.
///
/// Trims surrounding whitespace, collapses consecutive `*` wildcards, rejects
/// control characters (`\0`, `\n`, `\r`), and requires at least
/// [`MIN_WINDOW_TITLE_LEN`] non-wildcard, non-whitespace characters.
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
    let mut normalized = String::with_capacity(s.len());
    let mut prev_star = false;
    let mut literal_chars = 0usize;
    for ch in s.chars() {
        if ch == '*' {
            if !prev_star {
                normalized.push('*');
                prev_star = true;
            }
        } else {
            prev_star = false;
            if !ch.is_whitespace() {
                literal_chars += 1;
            }
            normalized.push(ch);
        }
    }
    if literal_chars < MIN_WINDOW_TITLE_LEN {
        return invalid(format!(
            "“{s}”: a window title pattern needs at least {MIN_WINDOW_TITLE_LEN} non-wildcard characters"
        ));
    }
    Ok(normalized)
}

/// Case-insensitive matching for window titles.
///
/// Patterns without `*` match as a case-insensitive substring anywhere in
/// `title`. Patterns containing `*` use full-string wildcard matching where
/// `*` matches zero or more characters.
pub fn window_title_matches(title: &str, pattern: &str) -> bool {
    if title.is_empty() || pattern.is_empty() {
        return false;
    }
    let text = title.to_lowercase();
    let pat = pattern.to_lowercase();
    if !pat.contains('*') {
        return text.contains(&pat);
    }
    let text_chars: Vec<char> = text.chars().collect();
    let pat_chars: Vec<char> = pat.chars().collect();
    wildcard_matches(&text_chars, &pat_chars, '*')
}
