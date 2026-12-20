use std::borrow::{Borrow, Cow};
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasher, Hash};

use super::block::{
    AppMode, BlockConfig, COLORS, MAX_APPS, MAX_BLOCK_NAME_CHARS, MAX_WEBSITES, MAX_WINDOW_TITLES,
};
use super::lock::{
    LockKind, MAX_COOLDOWN_MINUTES, MAX_PROTECT_DAYS, MAX_PROTECT_SECONDS, MAX_RANDOM_LENGTH,
    MIN_COOLDOWN_MINUTES, MIN_RANDOM_LENGTH,
};
use super::schedule::{normalize_schedule, schedule_minutes};

/// Process names that must never be killed, no matter what a user enters.
const PROTECTED: &[&str] = &["deepwork", "deepwork-daemon"];

/// Those of the desktop and its sessions, per system (lowercase, on Windows
/// without `.exe`).
#[cfg(not(any(windows, target_os = "macos")))]
const PROTECTED_HERE: &[&str] = &[
    "systemd",
    "init",
    "dbus-daemon",
    "dbus-broker",
    "gnome-shell",
    "gnome-session-binary",
    "kwin_wayland",
    "kwin_x11",
    "plasmashell",
    "xorg",
    "xwayland",
    "gdm",
    "sddm",
    "lightdm",
    "sshd",
    "login",
    "sudo",
    "su",
    "pkexec",
    "polkitd",
    "bash",
    "zsh",
    "fish",
    "sh",
    "dash",
    "pipewire",
    "wireplumber",
    "pulseaudio",
    "networkmanager",
    "mutter",
    "loginctl",
    "systemctl",
    "kworker",
    "xdg-desktop-portal",
];

#[cfg(windows)]
const PROTECTED_HERE: &[&str] = &[
    "applicationframehost",
    "atbroker",
    "audiodg",
    "cmd",
    "conhost",
    "consent",
    "credentialuibroker",
    "csrss",
    "ctfmon",
    "deepworkctl",
    "dllhost",
    "dwm",
    "explorer",
    "fontdrvhost",
    "livecaptions",
    "lockapp",
    "logonui",
    "lsaiso",
    "lsass",
    "magnify",
    "msiexec",
    "narrator",
    "openconsole",
    "osk",
    "powershell",
    "pwsh",
    "rundll32",
    "runtimebroker",
    "searchhost",
    "securityhealthsystray",
    "services",
    "shellexperiencehost",
    "shellhost",
    "sihost",
    "smss",
    "spoolsv",
    "startmenuexperiencehost",
    "svchost",
    "taskhostw",
    "textinputhost",
    "userinit",
    "utilman",
    "voiceaccess",
    "wininit",
    "winlogon",
    "wudfhost",
];

#[cfg(target_os = "macos")]
const PROTECTED_HERE: &[&str] = &[
    "deepworkctl",
    "bash",
    "cfprefsd",
    "controlcenter",
    "controlstrip",
    "coreauthd",
    "coreservicesuiagent",
    "distnoted",
    "dock",
    "finder",
    "kernel_task",
    "launchd",
    "launchservicesd",
    "login",
    "loginwindow",
    "lsd",
    "notificationcenter",
    "secd",
    "securityagent",
    "sh",
    "sshd",
    "su",
    "sudo",
    "systemuiserver",
    "tccd",
    "universalaccessd",
    "usereventagent",
    "windowmanager",
    "windowserver",
    "zsh",
];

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
    if bytes.len() < 4 || bytes.len() > 253 {
        return false;
    }
    if bytes.starts_with(b"www.") {
        return false;
    }
    let mut label_len = 0usize;
    let mut label_count = 0usize;
    let mut label_all_digits = true;
    let mut prev = b'.';
    for &b in bytes {
        if b == b'.' {
            if label_len == 0 || label_len > 63 || prev == b'-' {
                return false;
            }
            label_count += 1;
            label_len = 0;
            label_all_digits = true;
        } else if b.is_ascii_lowercase() {
            label_len += 1;
            label_all_digits = false;
        } else if b.is_ascii_digit() {
            label_len += 1;
        } else if b == b'-' {
            if label_len == 0 {
                return false;
            }
            label_len += 1;
            label_all_digits = false;
        } else {
            return false;
        }
        prev = b;
    }
    label_count >= 1 && (2..=63).contains(&label_len) && prev != b'-' && !label_all_digits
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
    if let Some(i) = s.rfind('@') {
        s = &s[i + 1..];
    }
    if let Some(i) = s.find(':') {
        s = &s[..i];
    }
    s = s.trim_matches('.');
    while let Some(rest) = s.strip_prefix("*.") {
        s = rest;
    }
    if s.as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
        && s.bytes().filter(|&b| b == b'.').count() >= 2
    {
        s = &s[4..];
    }

    if s.len() > 253 {
        return invalid(format!("“{}” is not a valid website", trimmed));
    }

    let mut label_count = 0usize;
    let mut last_label = "";
    let mut has_upper = false;
    for label in s.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 63
            || bytes[0] == b'-'
            || bytes[bytes.len() - 1] == b'-'
        {
            return invalid(format!("“{}” is not a valid website", trimmed));
        }
        for &b in bytes {
            if b.is_ascii_uppercase() {
                has_upper = true;
            } else if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return invalid(format!("“{}” is not a valid website", trimmed));
            }
        }
        label_count += 1;
        last_label = label;
    }

    let tld_ok = last_label.len() >= 2 && !last_label.bytes().all(|b| b.is_ascii_digit());
    if label_count < 2 || !tld_ok {
        return invalid(format!("“{}” is not a valid website", trimmed));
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

/// Iterative wildcard prefix matcher where `*` matches zero or more bytes and
/// `pattern` has an implicit trailing `*` (matching Chromium URL filter and
/// Firefox `WebsiteFilter` `*://host/path*` prefix semantics).
fn wildcard_prefix_matches(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p[pi] == t[ti] {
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
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    // `pattern` matched a prefix of `text` if we reached the end of `pattern`,
    // OR check if `pattern` already matched completely before `ti == t.len()`.
    pi == p.len()
}

/// Prefix-aware wildcard check: returns true if `pattern` (with implicit
/// trailing `*`) matches `text`.
fn path_pattern_covers(narrower_path: &str, broader_path: &str) -> bool {
    if narrower_path == broader_path {
        return true;
    }
    if !broader_path.contains('*') {
        return narrower_path.starts_with(broader_path);
    }
    // Append an implicit trailing `*` if not already present so
    // `reddit.com/r/*/top` covers `reddit.com/r/all/top/week`.
    if broader_path.ends_with('*') {
        wildcard_prefix_matches(narrower_path, broader_path)
    } else {
        let mut with_star = String::with_capacity(broader_path.len() + 1);
        with_star.push_str(broader_path);
        with_star.push('*');
        wildcard_prefix_matches(narrower_path, &with_star)
    }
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
    if trimmed.is_empty() {
        return invalid(format!("“{trimmed}” is not a valid website"));
    }
    if is_plain_lowercase_domain(trimmed) {
        return Ok(trimmed.to_string());
    }
    if trimmed.len() > MAX_WEBSITE_RULE_LEN {
        return invalid(format!(
            "“{trimmed}” is too long (maximum {MAX_WEBSITE_RULE_LEN} characters)"
        ));
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return invalid(format!("“{trimmed}” is not a valid website"));
    }

    let mut s = trimmed;
    if let Some(i) = s.find("://") {
        let scheme = &s[..i];
        if !scheme.contains(['/', '?', '#']) {
            if !(scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https")
                || scheme == "*")
            {
                return invalid(format!(
                    "“{trimmed}” uses an unsupported URL scheme; use http://, https://, or omit the scheme"
                ));
            }
            s = &s[i + 3..];
        }
    }

    if s.contains('#') {
        return invalid(format!(
            "“{trimmed}” contains a URL fragment (#...), which browsers cannot filter; remove the # fragment"
        ));
    }

    let (authority, rest) = match s.find(['/', '?']) {
        Some(i) => (&s[..i], Some(&s[i..])),
        None => (s, None),
    };

    // Normalize authority (strip userinfo, port, leading/trailing dots, leading `*.`, leading `www.`).
    let mut host = authority;
    if let Some(i) = host.rfind('@') {
        host = &host[i + 1..];
    }
    if let Some(i) = host.find(':') {
        host = &host[..i];
    }
    host = host.trim_matches('.');
    while let Some(r) = host.strip_prefix("*.") {
        host = r;
    }
    if host.contains('*') {
        return invalid(format!(
            "“{trimmed}” uses unsupported wildcard syntax in the domain; wildcards (*) are only supported in the URL path (e.g. reddit.com/r/*/top)"
        ));
    }
    if host
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
        && host.bytes().filter(|&b| b == b'.').count() >= 2
    {
        host = &host[4..];
    }

    let normalized_host = normalize_domain_cow(host)
        .map_err(|_| ValidationError(format!("“{trimmed}” is not a valid website")))?;

    let Some(rest) = rest else {
        return Ok(normalized_host.into_owned());
    };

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

    // Collapse repeated `/` and consecutive `*` in the path portion, and ensure a leading `/`.
    let mut path = String::with_capacity(raw_path.len().max(1));
    path.push('/');
    let mut prev_slash = true;
    let mut prev_star = false;
    for ch in raw_path.chars() {
        if ch == '/' {
            if !prev_slash {
                path.push('/');
                prev_slash = true;
            }
            prev_star = false;
        } else if ch == '*' {
            if !prev_star {
                path.push('*');
                prev_star = true;
            }
            prev_slash = false;
        } else {
            path.push(ch);
            prev_slash = false;
            prev_star = false;
        }
    }

    // Strip trailing `/` when there's a non-root path (and no query string).
    if raw_query.is_none() && path.len() > 1 && path.ends_with('/') {
        path.pop();
    }

    if let Some(query) = raw_query {
        // Collapse consecutive `*` in query too.
        let mut norm_query = String::with_capacity(query.len());
        let mut q_prev_star = false;
        for ch in query.chars() {
            if ch == '*' {
                if !q_prev_star {
                    norm_query.push('*');
                    q_prev_star = true;
                }
            } else {
                norm_query.push(ch);
                q_prev_star = false;
            }
        }
        let mut out = String::with_capacity(normalized_host.len() + path.len() + norm_query.len());
        out.push_str(&normalized_host);
        out.push_str(&path);
        out.push_str(&norm_query);
        return Ok(out);
    }

    // Root path `/` or `/*` covers the entire domain, so normalize to the bare domain.
    if path == "/" || path == "/*" {
        return Ok(normalized_host.into_owned());
    }

    let mut out = String::with_capacity(normalized_host.len() + path.len());
    out.push_str(&normalized_host);
    out.push_str(&path);
    Ok(out)
}

pub fn is_protected_process(name: &str) -> bool {
    let n = name.to_lowercase();
    let n = if cfg!(windows) {
        n.strip_suffix(".exe").unwrap_or(&n)
    } else {
        &n
    };
    PROTECTED.contains(&n) || PROTECTED_HERE.contains(&n) || (cfg!(windows) && is_shell_package(n))
}

/// Packages that are parts of Windows (Start menu, search, Settings): their
/// family names end in its publisher id.
pub(crate) fn is_shell_package(family: &str) -> bool {
    family.to_lowercase().ends_with("_cw5n1h2txyewy")
}

/// Prefix for rules that match a substring of a process's full command line,
/// e.g. `cmd:net.minecraft.client.main.Main` for a Java game.
pub const CMD_PREFIX: &str = "cmd:";

/// Prefix for verified Linux system Flatpak allow-only rules,
/// e.g. `flatpak:org.mozilla.firefox`.
pub const FLATPAK_PREFIX: &str = "flatpak:";

/// Prefix for verified Linux Snap allow-only rules,
/// e.g. `snap:obsidian_obsidian`.
pub const SNAP_PREFIX: &str = "snap:";

/// A parsed Linux allow-only rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxAllowRule<'a> {
    Path(&'a str),
    Flatpak(&'a str),
    Snap { pkg: &'a str, app: &'a str },
}

/// Whether `path` is a canonical absolute Unix path (starts with `/`, has no
/// empty segments, and has no `.` or `..` segments).
pub fn is_canonical_linux_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty()
        && !path.contains('\0')
        && !path.contains('\n')
        && rest
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Whether `id` is a syntactically valid reverse-DNS Flatpak application ID
/// (e.g. `org.mozilla.firefox`, `com.1password.1Password`).
pub fn is_valid_flatpak_app_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 255 {
        return false;
    }
    let mut segments = id.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    if first.is_empty()
        || !first
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        || !first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return false;
    }
    let mut count = 1usize;
    for seg in segments {
        if seg.is_empty()
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return false;
        }
        count += 1;
    }
    count >= 3
}

/// Parse a Snap allow-only ID of the form `<pkg>_<app>` into `(pkg, app)`.
pub fn parse_snap_app_id(id: &str) -> Option<(&str, &str)> {
    let (pkg, app) = id.split_once('_')?;
    let pkg_ok = !pkg.is_empty()
        && pkg.len() <= 64
        && !pkg.starts_with('-')
        && !pkg.ends_with('-')
        && !pkg.contains("--")
        && pkg.bytes().any(|b| b.is_ascii_lowercase())
        && pkg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let app_ok = !app.is_empty()
        && app.len() <= 64
        && !app.starts_with('-')
        && !app.ends_with('-')
        && app
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (pkg_ok && app_ok).then_some((pkg, app))
}

/// Parse a Linux allow-only rule into a canonical path, Flatpak app ID, or
/// Snap `<pkg>_<app>` rule.
pub fn parse_linux_allow_rule(rule: &str) -> Option<LinuxAllowRule<'_>> {
    if is_canonical_linux_path(rule) {
        return Some(LinuxAllowRule::Path(rule));
    }
    if let Some(id) = rule.strip_prefix(FLATPAK_PREFIX) {
        return is_valid_flatpak_app_id(id).then_some(LinuxAllowRule::Flatpak(id));
    }
    if let Some(id) = rule.strip_prefix(SNAP_PREFIX) {
        return parse_snap_app_id(id).map(|(pkg, app)| LinuxAllowRule::Snap { pkg, app });
    }
    None
}

#[cfg(target_os = "linux")]
enum LinuxAllowPathMode {
    StrictCanonical,
    ResolveSymlinks,
}

#[cfg(target_os = "linux")]
fn validate_linux_allow_path(
    path: &str,
    mode: LinuxAllowPathMode,
) -> Result<String, ValidationError> {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    let canonical = std::fs::canonicalize(path).map_err(|_| {
        ValidationError(format!(
            "“{path}” does not exist or cannot be resolved; allow-only rules on Linux require a canonical root-owned executable path"
        ))
    })?;
    let canonical_str = match mode {
        LinuxAllowPathMode::StrictCanonical => {
            if canonical != Path::new(path) {
                return invalid(format!(
                    "“{path}” is not a canonical path (resolves to “{}”); use the canonical path instead",
                    canonical.display()
                ));
            }
            path
        }
        LinuxAllowPathMode::ResolveSymlinks => canonical
            .to_str()
            .filter(|s| is_canonical_linux_path(s))
            .ok_or_else(|| {
                ValidationError(format!(
                    "“{path}” does not resolve to a valid UTF-8 canonical path"
                ))
            })?,
    };
    let meta = std::fs::metadata(&canonical).map_err(|_| {
        ValidationError(format!(
            "“{path}” cannot be inspected; allow-only rules on Linux require a canonical root-owned executable path"
        ))
    })?;
    if !meta.is_file() {
        return invalid(format!(
            "“{path}” is not a regular executable file; allow-only rules on Linux require a canonical root-owned executable path"
        ));
    }
    if meta.uid() != 0 {
        return invalid(format!(
            "“{path}” is not owned by root; allow-only rules on Linux require a canonical root-owned executable path"
        ));
    }
    Ok(canonical_str.to_string())
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_flatpak_app_under(
    root: &std::path::Path,
    app_id: &str,
    expected_uid: u32,
) -> Result<(), ValidationError> {
    use std::os::unix::fs::MetadataExt;

    if !is_valid_flatpak_app_id(app_id) {
        return invalid(format!(
            "“{FLATPAK_PREFIX}{app_id}” is not a valid Flatpak application ID (e.g. flatpak:org.mozilla.firefox)"
        ));
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|_| {
        ValidationError(format!(
            "“{FLATPAK_PREFIX}{app_id}”: system Flatpak directory “{}” does not exist",
            root.display()
        ))
    })?;
    let root_meta = std::fs::metadata(&canonical_root).map_err(|_| {
        ValidationError(format!(
            "“{FLATPAK_PREFIX}{app_id}”: system Flatpak directory “{}” cannot be inspected",
            root.display()
        ))
    })?;
    if !root_meta.is_dir() || root_meta.uid() != expected_uid {
        return invalid(format!(
            "“{FLATPAK_PREFIX}{app_id}”: system Flatpak directory “{}” must be a root-owned directory",
            root.display()
        ));
    }
    let app_dir = canonical_root.join("app").join(app_id);
    let app_meta = std::fs::metadata(&app_dir).map_err(|_| {
        ValidationError(format!(
            "“{FLATPAK_PREFIX}{app_id}” is not installed as a system Flatpak under “{}”",
            root.display()
        ))
    })?;
    if !app_meta.is_dir() || app_meta.uid() != expected_uid {
        return invalid(format!(
            "“{FLATPAK_PREFIX}{app_id}” is not a root-owned system Flatpak under “{}”",
            root.display()
        ));
    }
    let active_dir = app_dir.join("current").join("active");
    let canonical_active = std::fs::canonicalize(&active_dir).map_err(|_| {
        ValidationError(format!(
            "“{FLATPAK_PREFIX}{app_id}” has no active system Flatpak deployment under “{}”",
            root.display()
        ))
    })?;
    if !canonical_active.starts_with(&canonical_root) {
        return invalid(format!(
            "“{FLATPAK_PREFIX}{app_id}” resolves outside the system Flatpak directory"
        ));
    }
    let active_meta = std::fs::metadata(&canonical_active).map_err(|_| {
        ValidationError(format!(
            "“{FLATPAK_PREFIX}{app_id}” active deployment cannot be inspected"
        ))
    })?;
    if !active_meta.is_dir() || active_meta.uid() != expected_uid {
        return invalid(format!(
            "“{FLATPAK_PREFIX}{app_id}” active deployment is not owned by root"
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn snap_yaml_has_app(yaml: &str, app: &str) -> bool {
    let mut in_apps = false;
    let mut app_indent: Option<usize> = None;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            in_apps = trimmed == "apps:"
                || trimmed
                    .strip_prefix("apps:")
                    .is_some_and(|rest| rest.trim().is_empty() || rest.trim().starts_with('#'));
            app_indent = None;
            continue;
        }
        if !in_apps {
            continue;
        }
        let target_indent = *app_indent.get_or_insert(indent);
        if indent != target_indent {
            continue;
        }
        let Some((key, _)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(['"', '\'']);
        if key == app {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_snap_app_under(
    root: &std::path::Path,
    pkg: &str,
    app: &str,
    expected_uid: u32,
) -> Result<(), ValidationError> {
    use std::os::unix::fs::MetadataExt;

    let id = format!("{pkg}_{app}");
    if parse_snap_app_id(&id).is_none() {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}” is not a valid Snap application rule (e.g. snap:obsidian_obsidian)"
        ));
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}”: system Snap directory “{}” does not exist",
            root.display()
        ))
    })?;
    let root_meta = std::fs::metadata(&canonical_root).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}”: system Snap directory “{}” cannot be inspected",
            root.display()
        ))
    })?;
    if !root_meta.is_dir() || root_meta.uid() != expected_uid {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}”: system Snap directory “{}” must be a root-owned directory",
            root.display()
        ));
    }
    let pkg_dir = canonical_root.join(pkg);
    let pkg_meta = std::fs::metadata(&pkg_dir).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}”: Snap package “{pkg}” is not installed under “{}”",
            root.display()
        ))
    })?;
    if !pkg_meta.is_dir() || pkg_meta.uid() != expected_uid {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}”: Snap package “{pkg}” is not owned by root"
        ));
    }
    let current_dir = pkg_dir.join("current");
    let canonical_current = std::fs::canonicalize(&current_dir).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}”: Snap package “{pkg}” has no active revision under “{}”",
            root.display()
        ))
    })?;
    if !canonical_current.starts_with(&pkg_dir) {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}” resolves outside the system Snap directory"
        ));
    }
    let current_meta = std::fs::metadata(&canonical_current).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}” active Snap revision cannot be inspected"
        ))
    })?;
    if !current_meta.is_dir() || current_meta.uid() != expected_uid {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}” active Snap revision is not owned by root"
        ));
    }
    let snap_yaml_path = canonical_current.join("meta").join("snap.yaml");
    let yaml_meta = std::fs::metadata(&snap_yaml_path).map_err(|_| {
        ValidationError(format!(
            "“{SNAP_PREFIX}{id}”: Snap metadata “{}” is missing",
            snap_yaml_path.display()
        ))
    })?;
    if !yaml_meta.is_file() || yaml_meta.uid() != expected_uid {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}”: Snap metadata is not a root-owned file"
        ));
    }
    let yaml = std::fs::read_to_string(&snap_yaml_path).map_err(|_| {
        ValidationError(format!("“{SNAP_PREFIX}{id}”: Snap metadata cannot be read"))
    })?;
    let desktop_exists = canonical_current
        .join("meta")
        .join("gui")
        .join(format!("{app}.desktop"))
        .is_file();
    if !snap_yaml_has_app(&yaml, app) && !desktop_exists {
        return invalid(format!(
            "“{SNAP_PREFIX}{id}”: Snap package “{pkg}” does not define app “{app}”"
        ));
    }
    Ok(())
}

/// Verify that a Linux allow-only rule refers to an existing, canonical,
/// root-owned executable file on disk.
#[cfg(target_os = "linux")]
pub fn verify_linux_allow_path(path: &str) -> Result<(), ValidationError> {
    if !is_canonical_linux_path(path) {
        return invalid(format!(
            "“{path}”: allow-only rules on Linux must be canonical absolute executable paths (e.g. /usr/bin/firefox)"
        ));
    }
    validate_linux_allow_path(path, LinuxAllowPathMode::StrictCanonical).map(|_| ())
}

/// Verify that a Linux allow-only rule refers to an existing root-owned
/// executable path, a system-installed Flatpak under `/var/lib/flatpak`, or a
/// Snap under `/snap`.
#[cfg(target_os = "linux")]
pub fn verify_linux_allow_rule(rule: &str) -> Result<(), ValidationError> {
    match parse_linux_allow_rule(rule) {
        Some(LinuxAllowRule::Path(path)) => {
            validate_linux_allow_path(path, LinuxAllowPathMode::StrictCanonical).map(|_| ())
        }
        Some(LinuxAllowRule::Flatpak(app_id)) => {
            verify_flatpak_app_under(std::path::Path::new("/var/lib/flatpak"), app_id, 0)
        }
        Some(LinuxAllowRule::Snap { pkg, app }) => {
            verify_snap_app_under(std::path::Path::new("/snap"), pkg, app, 0)
        }
        None => invalid(format!(
            "“{rule}”: allow-only rules on Linux must be canonical absolute executable paths (e.g. /usr/bin/firefox), system Flatpak IDs (e.g. flatpak:org.mozilla.firefox), or Snap IDs (e.g. snap:obsidian_obsidian)"
        )),
    }
}

/// Resolve a user-entered Linux allow-only path (following symlinks via
/// [`std::fs::canonicalize`]), verify that the target is an existing
/// root-owned regular file, and return its canonical path string.
#[cfg(target_os = "linux")]
pub fn resolve_linux_allow_path(path: &str) -> Result<String, ValidationError> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/') || trimmed.contains('\0') || trimmed.contains('\n') {
        return invalid(format!(
            "“{trimmed}”: allow-only rules on Linux must be absolute executable paths (e.g. /usr/bin/firefox)"
        ));
    }
    validate_linux_allow_path(trimmed, LinuxAllowPathMode::ResolveSymlinks)
}

/// Resolve a user-entered Linux allow-only rule: canonical root-owned path
/// (resolving symlinks), system-installed Flatpak (`flatpak:<app_id>`), or
/// Snap (`snap:<pkg>_<app>`).
#[cfg(target_os = "linux")]
pub fn resolve_linux_allow_rule(rule: &str) -> Result<String, ValidationError> {
    let trimmed = rule.trim();
    if trimmed.starts_with(FLATPAK_PREFIX) || trimmed.starts_with(SNAP_PREFIX) {
        verify_linux_allow_rule(trimmed)?;
        return Ok(trimmed.to_string());
    }
    if trimmed.starts_with('/') && !trimmed.contains('\0') && !trimmed.contains('\n') {
        return validate_linux_allow_path(trimmed, LinuxAllowPathMode::ResolveSymlinks);
    }
    invalid(format!(
        "“{trimmed}”: allow-only rules on Linux must be absolute executable paths (e.g. /usr/bin/firefox), system Flatpak IDs (e.g. flatpak:org.mozilla.firefox), or Snap IDs (e.g. snap:obsidian_obsidian)"
    ))
}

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

/// Case-insensitive wildcard matching for window titles (`*` matches zero or
/// more characters).
pub fn window_title_matches(title: &str, pattern: &str) -> bool {
    if title.is_empty() || pattern.is_empty() {
        return false;
    }
    let text: Vec<char> = title.to_lowercase().chars().collect();
    let pat: Vec<char> = pattern.to_lowercase().chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < pat.len() && pat[pi] == text[ti] {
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
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

/// Validate and normalize a config coming from a client.
pub fn validate_config(c: BlockConfig) -> Result<BlockConfig, ValidationError> {
    validate_config_at(c, crate::now())
}

/// Validate and normalize a config relative to `now` (unix seconds).
pub fn validate_config_at(mut c: BlockConfig, now: f64) -> Result<BlockConfig, ValidationError> {
    c.name = c.name.trim().chars().take(MAX_BLOCK_NAME_CHARS).collect();
    if c.name.is_empty() {
        c.name = "Untitled block".into();
    }
    if !COLORS.contains(&c.color.as_str()) {
        c.color = "blue".into();
    }
    let mut seen = BTreeSet::new();
    c.websites = c
        .websites
        .iter()
        .filter(|w| !w.trim().is_empty())
        .map(|w| normalize_website_rule(w))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect();
    let mut seen = BTreeSet::new();
    c.website_exceptions = c
        .website_exceptions
        .iter()
        .filter(|w| !w.trim().is_empty())
        .map(|w| normalize_website_rule(w))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect();
    let mut seen = BTreeSet::new();
    c.apps = c
        .apps
        .iter()
        .filter(|a| !a.trim().is_empty())
        .map(|a| normalize_app_rule(a, c.app_mode))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|a| seen.insert(a.to_lowercase()))
        .collect();
    let mut seen = BTreeSet::new();
    c.window_titles = c
        .window_titles
        .iter()
        .filter(|t| !t.trim().is_empty())
        .map(|t| normalize_window_title(t))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|t| seen.insert(t.to_lowercase()))
        .collect();
    if c.websites.len() > MAX_WEBSITES {
        return invalid(format!(
            "A block can hold at most {MAX_WEBSITES} websites (this one has {})",
            c.websites.len()
        ));
    }
    if c.website_exceptions.len() > MAX_WEBSITES {
        return invalid(format!(
            "A block can hold at most {MAX_WEBSITES} website exceptions (this one has {})",
            c.website_exceptions.len()
        ));
    }
    if c.apps.len() > MAX_APPS {
        return invalid(format!(
            "A block can hold at most {MAX_APPS} apps (this one has {})",
            c.apps.len()
        ));
    }
    if c.window_titles.len() > MAX_WINDOW_TITLES {
        return invalid(format!(
            "A block can hold at most {MAX_WINDOW_TITLES} window titles (this one has {})",
            c.window_titles.len()
        ));
    }
    let mut seen = BTreeSet::new();
    for id in &c.lists {
        if crate::lists::get(id).is_none() {
            return invalid(format!("Unknown filter list “{id}”"));
        }
    }
    c.lists.retain(|id| seen.insert(id.clone()));
    c.schedule = normalize_schedule(&c.schedule);
    c.random_length = c.random_length.clamp(MIN_RANDOM_LENGTH, MAX_RANDOM_LENGTH);
    c.cooldown_minutes = c
        .cooldown_minutes
        .clamp(MIN_COOLDOWN_MINUTES, MAX_COOLDOWN_MINUTES);
    c.allowance_minutes = c.allowance_minutes.min(24 * 60);
    c.usage_limit_minutes = c.usage_limit_minutes.min(24 * 60);
    if c.usage_limit_minutes == 0 {
        c.usage_limit_enabled = false;
    }
    c.break_every = c.break_every.min(24 * 60);
    c.break_length = c.break_length.min(24 * 60);
    if !c.protect_until.is_finite() || c.protect_until < 0.0 {
        c.protect_until = 0.0;
    }
    if c.protect_until > now + MAX_PROTECT_SECONDS {
        return invalid(format!(
            "Protection date can be at most {MAX_PROTECT_DAYS} days from now"
        ));
    }
    Ok(c)
}

/// Explain why replacing `old` with `new` would make a block less strict.
///
/// Adding websites/apps/schedule time, lengthening the random text or
/// extending the protection date are all allowed while a block is locked;
/// nothing else is. `new` must already be validated.
pub fn weakening_reasons(
    old: &BlockConfig,
    new: &BlockConfig,
    password_change: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    // Compare what actually gets blocked, so moving a site from the block's
    // own list into a filter list (or widening a path rule to a bare domain)
    // is fine, while removing path rules or narrowing a bare domain to a path
    // rule is rejected.
    let old_effective = old.effective_websites();
    let new_effective = new.effective_websites();
    if !old_effective.is_subset(&new_effective) {
        let new_bare: HashSet<&str> = new_effective
            .iter()
            .filter(|w| is_bare_domain_rule(w))
            .map(String::as_str)
            .collect();
        let new_paths: Vec<&str> = new_effective
            .iter()
            .filter(|w| is_path_or_wildcard_rule(w))
            .map(String::as_str)
            .collect();
        let weakened = old_effective.iter().any(|old_rule| {
            if new_effective.contains(old_rule) {
                return false;
            }
            if domain_matches_set(website_rule_host(old_rule), &new_bare) {
                return false;
            }
            if is_path_or_wildcard_rule(old_rule)
                && new_paths
                    .iter()
                    .any(|new_rule| website_rule_covered_by(old_rule, new_rule))
            {
                return false;
            }
            true
        });
        if weakened {
            reasons.push("remove websites");
        }
    }
    match (old.allowed_websites(), new.allowed_websites()) {
        (None, None) => {}
        (Some(old_allowed), Some(new_allowed)) => {
            let old_allowed: BTreeSet<&str> = old_allowed.iter().map(String::as_str).collect();
            if new_allowed
                .iter()
                .any(|w| !old_allowed.contains(w.as_str()))
            {
                reasons.push("allow more websites");
            }
        }
        _ => reasons.push("switch between blocking and allowing websites"),
    }
    let old_exceptions: BTreeSet<&str> =
        old.website_exceptions.iter().map(String::as_str).collect();
    if new
        .website_exceptions
        .iter()
        .any(|e| !old_exceptions.contains(e.as_str()))
    {
        reasons.push("add website exceptions");
    }
    let new_apps: BTreeSet<_> = new
        .effective_apps()
        .iter()
        .map(|a| a.to_lowercase())
        .collect();
    if old
        .effective_apps()
        .iter()
        .any(|a| !new_apps.contains(&a.to_lowercase()))
    {
        reasons.push("remove applications");
    }
    match (old.allowed_apps(), new.allowed_apps()) {
        (None, None) => {}
        (Some(old_allowed), Some(new_allowed)) => {
            let old_allowed: BTreeSet<_> = old_allowed.iter().map(|a| a.to_lowercase()).collect();
            if new_allowed
                .iter()
                .any(|a| !old_allowed.contains(&a.to_lowercase()))
            {
                reasons.push("allow more applications");
            }
        }
        _ => reasons.push("switch between blocking and allowing applications"),
    }
    let new_titles: BTreeSet<_> = new.window_titles.iter().map(|t| t.to_lowercase()).collect();
    if old
        .window_titles
        .iter()
        .any(|t| !new_titles.contains(&t.to_lowercase()))
    {
        reasons.push("remove window titles");
    }
    if old.schedule_enabled {
        if !new.schedule_enabled {
            reasons.push("turn off the schedule");
        } else if !schedule_minutes(&old.schedule).is_subset(&schedule_minutes(&new.schedule)) {
            reasons.push("shrink the schedule");
        }
    }
    if new.lock != old.lock && old.lock != LockKind::None {
        reasons.push("change the lock type");
    }
    if old.lock == LockKind::Random && new.random_length < old.random_length {
        reasons.push("shorten the unlock text");
    }
    if old.lock == LockKind::Cooldown && new.cooldown_minutes < old.cooldown_minutes {
        reasons.push("shorten the cooldown delay");
    }
    if new.allowance_minutes > old.allowance_minutes {
        reasons.push("increase the allowance");
    }
    let old_usage_limit = old.usage_limit_enabled && old.usage_limit_minutes > 0;
    let new_usage_limit = new.usage_limit_enabled && new.usage_limit_minutes > 0;
    if old_usage_limit {
        if !new_usage_limit {
            reasons.push("turn off the daily usage limit");
        } else if new.usage_limit_minutes > old.usage_limit_minutes {
            reasons.push("increase the daily usage limit");
        }
    }
    let old_breaks = old.break_every > 0 && old.break_length > 0;
    let new_breaks = new.break_every > 0 && new.break_length > 0;
    if new_breaks
        && (!old_breaks || new.break_every < old.break_every || new.break_length > old.break_length)
    {
        reasons.push("add or lengthen breaks");
    }
    if new.protect_until < old.protect_until {
        reasons.push("shorten the protection period");
    }
    if password_change && old.lock == LockKind::Password {
        reasons.push("change the password");
    }
    reasons
}
