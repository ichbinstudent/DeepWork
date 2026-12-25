#[cfg(target_os = "linux")]
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
use super::{ValidationError, invalid, parse_snap_yaml};

/// Prefix for rules that match a substring of a process's full command line,
/// e.g. `cmd:net.minecraft.client.main.Main` for a Java game.
pub const CMD_PREFIX: &str = "cmd:";

/// Prefix of rules that allow an app from a system-wide Flatpak installation,
/// e.g. `flatpak:org.mozilla.firefox`.
pub const FLATPAK_PREFIX: &str = "flatpak:";

/// Prefix of rules that allow an app of a snap, e.g. `snap:obsidian_obsidian`.
pub const SNAP_PREFIX: &str = "snap:";

/// A parsed Linux allow-only rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxAllowRule<'a> {
    Path(&'a str),
    Flatpak(&'a str),
    Snap { pkg: &'a str, app: &'a str },
}

/// Whether `path` is relative and stays inside its folder: no part of it is
/// empty, `.` or `..`.
pub fn is_inner_path(path: &str) -> bool {
    !path.contains(['\0', '\n']) && !path.split('/').any(|part| ["", ".", ".."].contains(&part))
}

/// Whether `path` is an absolute path without empty parts, `.` and `..`.
pub fn is_canonical_linux_path(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(is_inner_path)
}

/// Whether `id` could be that of a Flatpak app: at least three parts, such as
/// `org.mozilla.firefox` or `com.1password.1Password`.
pub fn is_valid_flatpak_app_id(id: &str) -> bool {
    let is_part = |part: &str| {
        let mut bytes = part.bytes();
        !part.is_empty() && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    id.len() <= 255
        && id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && id.split('.').count() >= 3
        && id.split('.').all(is_part)
}

/// The package and app of a snap ID, `<package>_<app>`.
pub fn parse_snap_app_id(id: &str) -> Option<(&str, &str)> {
    let (pkg, app) = id.split_once('_')?;
    let is_name = |name: &str, is_part: fn(u8) -> bool| {
        (1..=64).contains(&name.len())
            && !(name.starts_with('-') || name.ends_with('-'))
            && name.bytes().all(is_part)
    };
    let pkg_ok = is_name(pkg, |b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
    }) && !pkg.contains("--")
        && pkg.bytes().any(|b| b.is_ascii_lowercase());
    let app_ok = is_name(app, |b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (pkg_ok && app_ok).then_some((pkg, app))
}

/// Parse a Linux allow-only rule into a canonical path, Flatpak app ID, or
/// Snap `<pkg>_<app>` rule.
pub fn parse_linux_allow_rule(rule: &str) -> Option<LinuxAllowRule<'_>> {
    if let Some(id) = rule.strip_prefix(FLATPAK_PREFIX) {
        return is_valid_flatpak_app_id(id).then_some(LinuxAllowRule::Flatpak(id));
    }
    if let Some(id) = rule.strip_prefix(SNAP_PREFIX) {
        return parse_snap_app_id(id).map(|(pkg, app)| LinuxAllowRule::Snap { pkg, app });
    }
    is_canonical_linux_path(rule).then_some(LinuxAllowRule::Path(rule))
}

#[cfg(target_os = "linux")]
pub(super) const EXAMPLES: &str = "(e.g. /usr/bin/firefox), system Flatpak IDs (e.g. \
                                   flatpak:org.mozilla.firefox), or Snap IDs (e.g. \
                                   snap:obsidian_obsidian)";

/// The program at `path`, which has to be root's. Links to it are only fine
/// with `resolve`.
#[cfg(target_os = "linux")]
fn roots_program(path: &str, resolve: bool) -> Result<String, ValidationError> {
    let refuse = |reason: &str| {
        invalid(format!(
            "“{path}” {reason}; allow-only rules on Linux require a canonical root-owned \
             executable path"
        ))
    };
    let Ok(canonical) = fs::canonicalize(path) else {
        return refuse("does not exist or cannot be resolved");
    };
    if !resolve && canonical != Path::new(path) {
        let target = canonical.display();
        return refuse(&format!("is not a canonical path (resolves to “{target}”)"));
    }
    let Some(program) = canonical
        .to_str()
        .filter(|path| is_canonical_linux_path(path))
    else {
        return refuse("does not resolve to a valid UTF-8 canonical path");
    };
    match fs::metadata(&canonical) {
        Err(_) => refuse("cannot be inspected"),
        Ok(meta) if !meta.is_file() => refuse("is not a regular executable file"),
        Ok(meta) if meta.uid() != 0 => refuse("is not owned by root"),
        Ok(_) => Ok(program.to_string()),
    }
}

/// Where Flatpak and snapd install apps for all users. Only what `uid`, which
/// is root, owns counts.
#[cfg(target_os = "linux")]
pub(crate) struct Installed<'a> {
    pub flatpaks: &'a Path,
    pub snaps: &'a Path,
    pub uid: u32,
}

#[cfg(target_os = "linux")]
impl Installed<'_> {
    /// The folder that `path` leads to, if it's root's and not outside of
    /// `parent`.
    fn folder(&self, path: &Path, parent: Option<&Path>) -> Option<PathBuf> {
        let path = fs::canonicalize(path).ok()?;
        let meta = fs::metadata(&path).ok()?;
        let inside = parent.is_none_or(|parent| path.starts_with(parent));
        (inside && meta.is_dir() && meta.uid() == self.uid).then_some(path)
    }

    /// Whether an app that a rule names is there, or what is missing.
    pub(crate) fn check(&self, rule: &LinuxAllowRule<'_>) -> Result<(), String> {
        let (root, folder, active) = match *rule {
            LinuxAllowRule::Path(_) => return Ok(()),
            LinuxAllowRule::Flatpak(id) => (self.flatpaks, format!("app/{id}"), "current/active"),
            LinuxAllowRule::Snap { pkg, .. } => (self.snaps, pkg.to_string(), "current"),
        };
        let place = root.display();
        let root = self
            .folder(root, None)
            .ok_or_else(|| format!("there is no root-owned “{place}”"))?;
        let app = self
            .folder(&root.join(folder), Some(&root))
            .ok_or_else(|| format!("it is not installed for all users (in “{place}”)"))?;
        let active = self
            .folder(&app.join(active), Some(&app))
            .ok_or_else(|| format!("no version of it is active in “{place}”"))?;
        if let LinuxAllowRule::Snap { app, .. } = *rule {
            let yaml = active.join("meta/snap.yaml");
            let meta = fs::metadata(&yaml).ok();
            let text = meta
                .filter(|meta| meta.is_file() && meta.uid() == self.uid)
                .and_then(|_| fs::read_to_string(&yaml).ok())
                .ok_or_else(|| format!("“{}” is missing or not root's", yaml.display()))?;
            if !parse_snap_yaml(&text).1.contains_key(app)
                && !active.join(format!("meta/gui/{app}.desktop")).is_file()
            {
                return Err(format!("the snap does not have an app “{app}”"));
            }
        }
        Ok(())
    }
}

/// Checks that an allow-only rule names a program of root, or an app that is
/// installed for all users.
#[cfg(target_os = "linux")]
pub fn verify_linux_allow_rule(rule: &str) -> Result<(), ValidationError> {
    let installed = Installed {
        flatpaks: Path::new("/var/lib/flatpak"),
        snaps: Path::new("/snap"),
        uid: 0,
    };
    match parse_linux_allow_rule(rule) {
        Some(LinuxAllowRule::Path(path)) => roots_program(path, false).map(drop),
        Some(app) => installed
            .check(&app)
            .map_err(|reason| ValidationError(format!("“{rule}”: {reason}"))),
        None => invalid(format!(
            "“{rule}”: allow-only rules on Linux must be canonical absolute executable paths \
             {EXAMPLES}"
        )),
    }
}

/// The allow-only rule for what somebody entered: like
/// [`verify_linux_allow_rule`], but it may be a link to a program.
#[cfg(target_os = "linux")]
pub fn resolve_linux_allow_rule(rule: &str) -> Result<String, ValidationError> {
    let rule = rule.trim();
    if rule.starts_with('/') && !rule.contains(['\0', '\n']) {
        return roots_program(rule, true);
    }
    verify_linux_allow_rule(rule).map(|()| rule.to_string())
}
