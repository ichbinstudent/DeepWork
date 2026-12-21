#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use super::{ValidationError, invalid};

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
    let valid_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let mut segments = id.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    !id.is_empty()
        && id.len() <= 255
        && first
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && first.bytes().all(valid_byte)
        && segments.clone().count() >= 2
        && segments.all(|seg| !seg.is_empty() && seg.bytes().all(valid_byte))
}

/// Parse a Snap allow-only ID of the form `<pkg>_<app>` into `(pkg, app)`.
pub fn parse_snap_app_id(id: &str) -> Option<(&str, &str)> {
    let (pkg, app) = id.split_once('_')?;
    let valid_bounds =
        |s: &str| !s.is_empty() && s.len() <= 64 && !s.starts_with('-') && !s.ends_with('-');
    let pkg_ok = valid_bounds(pkg)
        && !pkg.contains("--")
        && pkg.bytes().any(|b| b.is_ascii_lowercase())
        && pkg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let app_ok = valid_bounds(app)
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
const LINUX_PATH_REQ: &str =
    "allow-only rules on Linux require a canonical root-owned executable path";

#[cfg(target_os = "linux")]
const LINUX_RULE_SUFFIX: &str = "(e.g. /usr/bin/firefox), system Flatpak IDs (e.g. flatpak:org.mozilla.firefox), or Snap IDs (e.g. snap:obsidian_obsidian)";

#[cfg(target_os = "linux")]
fn validate_linux_allow_path(
    path: &str,
    mode: LinuxAllowPathMode,
) -> Result<String, ValidationError> {
    let path_err = |reason: &str| ValidationError(format!("“{path}” {reason}; {LINUX_PATH_REQ}"));
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| path_err("does not exist or cannot be resolved"))?;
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
    let meta = std::fs::metadata(&canonical).map_err(|_| path_err("cannot be inspected"))?;
    if !meta.is_file() {
        return Err(path_err("is not a regular executable file"));
    }
    if meta.uid() != 0 {
        return Err(path_err("is not owned by root"));
    }
    Ok(canonical_str.to_string())
}

#[cfg(target_os = "linux")]
enum OwnedDirError {
    Canonicalize,
    OutsideParent,
    Metadata,
    NotOwnedDir,
}

#[cfg(target_os = "linux")]
fn verify_owned_dir(path: &Path, expected_uid: u32) -> Result<(), OwnedDirError> {
    let meta = std::fs::metadata(path).map_err(|_| OwnedDirError::Metadata)?;
    if !meta.is_dir() || meta.uid() != expected_uid {
        return Err(OwnedDirError::NotOwnedDir);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_canonical_owned_dir(
    path: &Path,
    within: Option<&Path>,
    expected_uid: u32,
) -> Result<PathBuf, OwnedDirError> {
    let canonical = std::fs::canonicalize(path).map_err(|_| OwnedDirError::Canonicalize)?;
    if let Some(parent) = within
        && !canonical.starts_with(parent)
    {
        return Err(OwnedDirError::OutsideParent);
    }
    verify_owned_dir(&canonical, expected_uid)?;
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn verify_system_root_dir(
    root: &Path,
    expected_uid: u32,
    label: &str,
    kind: &str,
) -> Result<PathBuf, ValidationError> {
    let d = root.display();
    verify_canonical_owned_dir(root, None, expected_uid).map_err(|err| {
        let reason = match err {
            OwnedDirError::Canonicalize => "does not exist",
            OwnedDirError::Metadata => "cannot be inspected",
            OwnedDirError::NotOwnedDir | OwnedDirError::OutsideParent => {
                "must be a root-owned directory"
            }
        };
        ValidationError(format!("“{label}”: system {kind} directory “{d}” {reason}"))
    })
}

#[cfg(target_os = "linux")]
fn map_active_dir_err(
    err: OwnedDirError,
    label: &str,
    kind: &str,
    target: &str,
    missing: impl FnOnce() -> String,
) -> ValidationError {
    ValidationError(match err {
        OwnedDirError::Canonicalize => missing(),
        OwnedDirError::OutsideParent => {
            format!("“{label}” resolves outside the system {kind} directory")
        }
        OwnedDirError::Metadata => format!("“{label}” active {target} cannot be inspected"),
        OwnedDirError::NotOwnedDir => format!("“{label}” active {target} is not owned by root"),
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_flatpak_app_under(
    root: &Path,
    app_id: &str,
    expected_uid: u32,
) -> Result<(), ValidationError> {
    let label = format!("{FLATPAK_PREFIX}{app_id}");
    if !is_valid_flatpak_app_id(app_id) {
        return invalid(format!(
            "“{label}” is not a valid Flatpak application ID (e.g. flatpak:org.mozilla.firefox)"
        ));
    }
    let d = root.display();
    let canonical_root = verify_system_root_dir(root, expected_uid, &label, "Flatpak")?;
    let app_dir = canonical_root.join("app").join(app_id);
    verify_owned_dir(&app_dir, expected_uid).map_err(|err| {
        let reason = if matches!(err, OwnedDirError::Metadata) {
            "is not installed as a system Flatpak"
        } else {
            "is not a root-owned system Flatpak"
        };
        ValidationError(format!("“{label}” {reason} under “{d}”"))
    })?;
    let active_dir = app_dir.join("current/active");
    verify_canonical_owned_dir(&active_dir, Some(&canonical_root), expected_uid)
        .map(|_| ())
        .map_err(|e| {
            map_active_dir_err(e, &label, "Flatpak", "deployment", || {
                format!("“{label}” has no active system Flatpak deployment under “{d}”")
            })
        })
}

#[cfg(target_os = "linux")]
fn snap_yaml_has_app(yaml: &str, app: &str) -> bool {
    let (mut in_apps, mut app_indent) = (false, None);
    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            in_apps = trimmed
                .strip_prefix("apps:")
                .is_some_and(|rest| rest.trim().is_empty() || rest.trim().starts_with('#'));
            app_indent = None;
            continue;
        }
        if !in_apps || indent != *app_indent.get_or_insert(indent) {
            continue;
        }
        if let Some((key, _)) = trimmed.split_once(':')
            && key.trim().trim_matches(['"', '\'']) == app
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_snap_app_under(
    root: &Path,
    pkg: &str,
    app: &str,
    expected_uid: u32,
) -> Result<(), ValidationError> {
    let id = format!("{pkg}_{app}");
    let label = format!("{SNAP_PREFIX}{id}");
    if parse_snap_app_id(&id).is_none() {
        return invalid(format!(
            "“{label}” is not a valid Snap application rule (e.g. snap:obsidian_obsidian)"
        ));
    }
    let d = root.display();
    let canonical_root = verify_system_root_dir(root, expected_uid, &label, "Snap")?;
    let pkg_dir = canonical_root.join(pkg);
    verify_owned_dir(&pkg_dir, expected_uid).map_err(|err| {
        ValidationError(if matches!(err, OwnedDirError::Metadata) {
            format!("“{label}”: Snap package “{pkg}” is not installed under “{d}”")
        } else {
            format!("“{label}”: Snap package “{pkg}” is not owned by root")
        })
    })?;
    let current_dir = pkg_dir.join("current");
    let canonical_current = verify_canonical_owned_dir(&current_dir, Some(&pkg_dir), expected_uid)
        .map_err(|err| {
            map_active_dir_err(err, &label, "Snap", "Snap revision", || {
                format!("“{label}”: Snap package “{pkg}” has no active revision under “{d}”")
            })
        })?;
    let snap_yaml_path = canonical_current.join("meta/snap.yaml");
    let yaml_meta = std::fs::metadata(&snap_yaml_path).map_err(|_| {
        ValidationError(format!(
            "“{label}”: Snap metadata “{}” is missing",
            snap_yaml_path.display()
        ))
    })?;
    if !yaml_meta.is_file() || yaml_meta.uid() != expected_uid {
        return invalid(format!("“{label}”: Snap metadata is not a root-owned file"));
    }
    let yaml = std::fs::read_to_string(&snap_yaml_path)
        .map_err(|_| ValidationError(format!("“{label}”: Snap metadata cannot be read")))?;
    let desktop_exists = canonical_current
        .join(format!("meta/gui/{app}.desktop"))
        .is_file();
    if !snap_yaml_has_app(&yaml, app) && !desktop_exists {
        return invalid(format!(
            "“{label}”: Snap package “{pkg}” does not define app “{app}”"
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
            verify_flatpak_app_under(Path::new("/var/lib/flatpak"), app_id, 0)
        }
        Some(LinuxAllowRule::Snap { pkg, app }) => {
            verify_snap_app_under(Path::new("/snap"), pkg, app, 0)
        }
        None => invalid(format!(
            "“{rule}”: allow-only rules on Linux must be canonical absolute executable paths {LINUX_RULE_SUFFIX}"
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
        "“{trimmed}”: allow-only rules on Linux must be absolute executable paths {LINUX_RULE_SUFFIX}"
    ))
}
