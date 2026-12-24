//! Reading processes from `/proc`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use deepwork_core::model::{
    FLATPAK_PREFIX, SNAP_PREFIX, is_valid_flatpak_app_id, parse_snap_app_id,
};
use deepwork_core::procinfo::{app_id_from_cgroup, app_unit_from_cgroup};

use crate::platform::ProcessTable;
use crate::procs::Proc;

struct AutostartCache {
    mtime: Option<SystemTime>,
    ids: HashSet<String>,
}

/// Live executable identity, mount namespace, and raw command line used to
/// revalidate cached process entries across `execve(2)` and namespace changes.
#[derive(PartialEq, Eq)]
struct LiveExec {
    exe_link: PathBuf,
    exe_dev: u64,
    exe_ino: u64,
    exe_uid: u32,
    mnt_ns: Option<u64>,
    cmdline: Vec<u8>,
}

impl LiveExec {
    fn read(base: &str) -> Option<Self> {
        let exe_path = format!("{base}/exe");
        let exe_meta = fs::metadata(&exe_path).ok()?;
        let exe_link = fs::read_link(&exe_path).ok()?;
        let mnt_ns = fs::metadata(format!("{base}/ns/mnt")).ok().map(|m| m.ino());
        let cmdline = fs::read(format!("{base}/cmdline")).unwrap_or_default();
        Some(Self {
            exe_link,
            exe_dev: exe_meta.dev(),
            exe_ino: exe_meta.ino(),
            exe_uid: exe_meta.uid(),
            mnt_ns,
            cmdline,
        })
    }
}

struct CachedProc {
    proc: Proc,
    exec: LiveExec,
}

/// Lists processes from `/proc`. Only processes of people's user accounts
/// count as closable; root and system accounts (services such as databases,
/// web servers or systemd-resolved) are never closed, whatever a block says.
pub struct ProcFs {
    /// Lowest uid of a person's account (`UID_MIN` in `/etc/login.defs`).
    uid_min: u32,
    /// `/etc/xdg/autostart`: what it starts at login is part of the system
    /// (input methods, applets, agents), not an app to close.
    autostart: PathBuf,
    autostart_cache: Mutex<Option<AutostartCache>>,
    /// User processes seen on the previous tick (pid to cached [`Proc`] and live
    /// exec identity), so unchanged processes skip cgroup parsing and string
    /// reconstruction while `execve(2)` or command-line changes invalidate the entry.
    known: Mutex<HashMap<u32, CachedProc>>,
}

impl ProcFs {
    pub fn new(uid_min: u32, autostart: PathBuf) -> Self {
        Self {
            uid_min,
            autostart,
            autostart_cache: Mutex::new(None),
            known: Mutex::new(HashMap::new()),
        }
    }

    /// Desktop ids the system starts at login (cached by directory mtime).
    fn system_autostart(&self) -> HashSet<String> {
        let mtime = fs::metadata(&self.autostart)
            .and_then(|m| m.modified())
            .ok();
        let mut cache = self
            .autostart_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cache.as_ref()
            && c.mtime == mtime
        {
            return c.ids.clone();
        }
        let ids: HashSet<String> = fs::read_dir(&self.autostart)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                Some(name.strip_suffix(".desktop")?.to_lowercase())
            })
            .collect();
        *cache = Some(AutostartCache {
            mtime,
            ids: ids.clone(),
        });
        ids
    }
    fn matches_live_proc(&self, p: &Proc) -> bool {
        if p.start_time == 0 {
            return false;
        }
        let Some((uid, _, start_time)) = read_proc_identity(p.pid) else {
            return false;
        };
        start_time == p.start_time && is_user_account(uid, self.uid_min)
    }
}

/// Whether `uid` belongs to a person rather than to root or a service.
pub fn is_user_account(uid: u32, uid_min: u32) -> bool {
    // systemd's DynamicUser= range, nobody, and the 16-bit "no user" id.
    const SYSTEM_RANGES: [std::ops::RangeInclusive<u32>; 2] = [61184..=65519, 65534..=65535];
    uid != 0 && uid >= uid_min && !SYSTEM_RANGES.iter().any(|r| r.contains(&uid))
}

/// Clear `app_unit` for root-owned system autostart processes so allow-only
/// blocks do not close desktop agents/applets started from `/etc/xdg/autostart`.
/// Unprivileged binaries cannot clear their `app_unit` by forging an autostart
/// `app_id`.
fn clear_autostart_unit(p: &mut Proc, system: &HashSet<String>) {
    if p.system_exe
        && p.app_id
            .as_ref()
            .is_some_and(|id| system.contains(&id.to_lowercase()))
    {
        p.app_unit = None;
    }
}

/// Opens a Linux process file descriptor for `pid` (`O_CLOEXEC` is set by the kernel).
fn pidfd_open(pid: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: plain syscall; a non-negative return value is a newly opened fd owned by us.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = RawFd::try_from(fd).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    // SAFETY: `raw` is a valid, newly opened file descriptor returned by `pidfd_open`.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Sends `sig` to the process pinned by `fd`.
fn pidfd_send_signal(fd: &OwnedFd, sig: libc::c_int) -> io::Result<()> {
    // SAFETY: `fd` is a valid open pidfd and `info` is null as permitted by `pidfd_send_signal(2)`.
    let ret = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            sig,
            std::ptr::null::<libc::siginfo_t>(),
            0 as libc::c_uint,
        )
    };
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl ProcessTable for ProcFs {
    fn list(&self) -> Vec<Proc> {
        let Ok(dir) = fs::read_dir("/proc") else {
            return vec![];
        };
        let system = self.system_autostart();
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let mut now = HashMap::new();
        for pid in dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok()) {
            let base = format!("/proc/{pid}");
            // The folder belongs to the process's effective user even when the
            // program made itself non-dumpable (only the files in it turn root's
            // then), so a program can't make itself look like a service.
            let Ok(meta) = fs::metadata(&base) else {
                continue;
            };
            let uid = meta.uid();
            if !is_user_account(uid, self.uid_min) {
                continue;
            }
            let Ok(stat) = fs::read_to_string(format!("{base}/stat")) else {
                continue;
            };
            let Some((comm, ppid, start_time)) = parse_stat(&stat) else {
                continue;
            };
            let Some(exec) = LiveExec::read(&base) else {
                continue;
            };
            let entry = match known.remove(&pid) {
                Some(mut cached)
                    if cached.proc.start_time == start_time
                        && cached.proc.comm == comm
                        && cached.exec == exec =>
                {
                    cached.proc.ppid = ppid;
                    cached
                }
                _ => {
                    let proc = build_proc_details(
                        pid,
                        &base,
                        uid,
                        self.uid_min,
                        (comm, ppid, start_time),
                        &exec,
                    );
                    CachedProc { proc, exec }
                }
            };
            now.insert(pid, entry);
        }
        *known = now;
        known
            .values()
            .map(|cached| {
                let mut p = cached.proc.clone();
                clear_autostart_unit(&mut p, &system);
                p
            })
            .collect()
    }

    fn knows_apps(&self) -> bool {
        true
    }

    fn terminate(&self, processes: &[Proc], force: bool) {
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        for p in processes {
            if p.start_time == 0 {
                continue;
            }
            let Ok(pid) = libc::pid_t::try_from(p.pid) else {
                continue;
            };
            if pid <= 0 {
                continue;
            }
            match pidfd_open(pid) {
                Ok(fd) => {
                    if self.matches_live_proc(p) {
                        let _ = pidfd_send_signal(&fd, sig);
                    }
                }
                Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => {
                    if self.matches_live_proc(p) {
                        // SAFETY: `pid > 0` and the kernel does not support `pidfd_open`.
                        unsafe { libc::kill(pid, sig) };
                    }
                }
                Err(_) => {}
            }
        }
    }
}

/// Extracts `(comm, ppid, start_time)` from `/proc/<pid>/stat`.
fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat[open + 1..close].trim_end().to_string();
    let mut fields = stat[close + 1..].split_whitespace();
    // Field 0 after ')' is state, field 1 is ppid, field 19 is starttime.
    let ppid = fields.nth(1)?.parse::<u32>().ok()?;
    let start_time = fields.nth(17)?.parse::<u64>().ok()?;
    Some((comm, ppid, start_time))
}

/// Reads `(uid, ppid, start_time)` for `pid` from `/proc/{pid}` and `/proc/{pid}/stat`.
///
/// The `/proc/{pid}` folder belongs to the process's effective user even when the
/// program made itself non-dumpable (only the files in it turn root's then), so a
/// program can't make itself look like a service.
fn read_proc_identity(pid: u32) -> Option<(u32, u32, u64)> {
    let base = format!("/proc/{pid}");
    let uid = fs::metadata(&base).ok()?.uid();
    let stat = fs::read_to_string(format!("{base}/stat")).ok()?;
    let (_, ppid, start_time) = parse_stat(&stat)?;
    Some((uid, ppid, start_time))
}

fn unescape_mountinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let oct =
                ((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0');
            out.push(oct as char);
            i += 4;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

struct MountInfoEntry<'a> {
    dev: &'a str,
    root: String,
    mount_point: String,
    mount_options: &'a str,
    fs_type: &'a str,
    super_options: &'a str,
}

fn parse_mountinfo(content: &str) -> Vec<MountInfoEntry<'_>> {
    let mut out = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let Some(sep) = fields.iter().skip(6).position(|&f| f == "-").map(|p| p + 6) else {
            continue;
        };
        if sep + 2 >= fields.len() {
            continue;
        }
        out.push(MountInfoEntry {
            dev: fields[2],
            root: unescape_mountinfo(fields[3]),
            mount_point: unescape_mountinfo(fields[4]),
            mount_options: fields[5],
            fs_type: fields[sep + 1],
            super_options: fields.get(sep + 3).copied().unwrap_or(""),
        });
    }
    out
}

/// Extracts `name=` from the `[Application]` section of a `.flatpak-info` file.
fn flatpak_info_app_name(content: &str) -> Option<&str> {
    let mut in_application = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_application = trimmed == "[Application]";
            continue;
        }
        if !in_application {
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=')
            && key.trim() == "name"
        {
            let name = val.trim();
            return (!name.is_empty()).then_some(name);
        }
    }
    None
}

fn strip_btrfs_subvol<'a>(root: &'a str, super_options: &str) -> &'a str {
    for opt in super_options.split(',') {
        if let Some(subvol) = opt.strip_prefix("subvol=")
            && subvol.starts_with('/')
            && subvol != "/"
            && let Some(rest) = root.strip_prefix(subvol)
            && rest.starts_with('/')
        {
            return rest;
        }
    }
    root
}

fn is_untrusted_fs(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "tmpfs" | "ramfs" | "devtmpfs" | "proc" | "sysfs" | "fuse"
    ) || fs_type.starts_with("fuse.")
}

struct ExeIdentity<'a> {
    path: &'a str,
    system_exe: bool,
    dev: u64,
    ino: u64,
}

fn format_dev_id(dev: u64) -> String {
    format!("{}:{}", libc::major(dev), libc::minor(dev))
}

fn is_mount_readonly(entry: &MountInfoEntry<'_>) -> bool {
    entry.mount_options.split(',').any(|o| o == "ro")
        || entry.super_options.split(',').any(|o| o == "ro")
}

fn has_readonly_flatpak_info_mount(entries: &[MountInfoEntry<'_>]) -> bool {
    let covering = entries
        .iter()
        .rev()
        .find(|e| e.mount_point == "/.flatpak-info")
        .or_else(|| entries.iter().rev().find(|e| e.mount_point == "/"));
    covering.is_some_and(is_mount_readonly)
}

fn is_safe_relative_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn verify_flatpak_mount_dir(
    entries: &[MountInfoEntry<'_>],
    mount_point: &str,
    canonical_root: &Path,
    canonical_root_str: &str,
    root_dev_id: &str,
    subdir: &str,
    expected_uid: u32,
) -> Option<PathBuf> {
    let entry = entries
        .iter()
        .rev()
        .find(|e| e.mount_point == mount_point)?;
    if is_untrusted_fs(entry.fs_type) {
        return None;
    }
    let expected_prefix = format!("{canonical_root_str}/{subdir}/");
    let separate_fs_prefix = format!("/{subdir}/");
    let effective_root = strip_btrfs_subvol(&entry.root, entry.super_options);
    let rel = if let Some(r) = effective_root.strip_prefix(&expected_prefix) {
        Some(r)
    } else if entry.dev == root_dev_id {
        effective_root.strip_prefix(&separate_fs_prefix)
    } else {
        None
    }?;
    if !is_safe_relative_path(rel) {
        return None;
    }
    let base_dir = canonical_root.join(subdir);
    let canonical_host = fs::canonicalize(base_dir.join(rel)).ok()?;
    if !canonical_host.starts_with(&base_dir) {
        return None;
    }
    let host_meta = fs::metadata(&canonical_host).ok()?;
    if !host_meta.is_dir() || host_meta.uid() != expected_uid {
        return None;
    }
    Some(canonical_host)
}

fn verify_exe_in_host_tree(
    exe: &ExeIdentity<'_>,
    mount_prefix: &str,
    canonical_host_dir: &Path,
    expected_uid: u32,
) -> bool {
    let rel = exe.path.strip_prefix(mount_prefix).or_else(|| {
        canonical_host_dir
            .to_str()
            .and_then(|s| exe.path.strip_prefix(s))
            .and_then(|r| r.strip_prefix('/'))
    });
    let Some(rel) = rel else {
        return false;
    };
    if !is_safe_relative_path(rel) {
        return false;
    }
    let Ok(canonical_exe) = fs::canonicalize(canonical_host_dir.join(rel)) else {
        return false;
    };
    if !canonical_exe.starts_with(canonical_host_dir) {
        return false;
    }
    let Ok(meta) = fs::metadata(&canonical_exe) else {
        return false;
    };
    meta.is_file() && meta.uid() == expected_uid && meta.dev() == exe.dev && meta.ino() == exe.ino
}

fn verify_flatpak_sandbox(
    app_id: &str,
    exe: &ExeIdentity<'_>,
    flatpak_info: &str,
    mountinfo: &str,
    flatpak_root: &Path,
    proc_root_app: Option<&Path>,
    expected_uid: u32,
) -> bool {
    if !exe.system_exe
        || !is_valid_flatpak_app_id(app_id)
        || flatpak_info_app_name(flatpak_info) != Some(app_id)
    {
        return false;
    }
    let entries = parse_mountinfo(mountinfo);
    if !has_readonly_flatpak_info_mount(&entries) {
        return false;
    }
    let Ok(canonical_root) = fs::canonicalize(flatpak_root) else {
        return false;
    };
    let Ok(root_meta) = fs::metadata(&canonical_root) else {
        return false;
    };
    if !root_meta.is_dir() || root_meta.uid() != expected_uid {
        return false;
    }
    let Some(canonical_root_str) = canonical_root.to_str() else {
        return false;
    };
    let root_dev_id = format_dev_id(root_meta.dev());

    let Some(canonical_app_host) = verify_flatpak_mount_dir(
        &entries,
        "/app",
        &canonical_root,
        canonical_root_str,
        &root_dev_id,
        &format!("app/{app_id}"),
        expected_uid,
    ) else {
        return false;
    };
    if let Some(proc_app) = proc_root_app {
        let Ok(host_meta) = fs::metadata(&canonical_app_host) else {
            return false;
        };
        let Ok(proc_meta) = fs::metadata(proc_app) else {
            return false;
        };
        if !proc_meta.is_dir()
            || proc_meta.uid() != expected_uid
            || proc_meta.dev() != host_meta.dev()
            || proc_meta.ino() != host_meta.ino()
        {
            return false;
        }
    }

    if verify_exe_in_host_tree(exe, "/app/", &canonical_app_host, expected_uid) {
        return true;
    }

    if let Some(canonical_usr_host) = verify_flatpak_mount_dir(
        &entries,
        "/usr",
        &canonical_root,
        canonical_root_str,
        &root_dev_id,
        "runtime",
        expected_uid,
    ) && verify_exe_in_host_tree(exe, "/usr/", &canonical_usr_host, expected_uid)
    {
        return true;
    }

    false
}

fn unquote_yaml_scalar(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('\'') && trimmed.ends_with('\''))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn extract_snap_command_paths(raw: &str) -> Vec<String> {
    let cleaned = unquote_yaml_scalar(raw);
    let mut out = Vec::new();
    for (idx, token) in cleaned.split_whitespace().enumerate() {
        let token = unquote_yaml_scalar(token);
        let normalized = token
            .strip_prefix("$SNAP/")
            .or_else(|| token.strip_prefix("${SNAP}/"))
            .or_else(|| (idx == 0).then(|| token.trim_start_matches('/')));
        if let Some(rel) = normalized
            && is_safe_relative_path(rel)
        {
            out.push(rel.to_string());
        }
    }
    out
}

enum SnapYamlState {
    TopLevel,
    Apps {
        app_indent: Option<usize>,
        current_app: Option<String>,
    },
    CommandChain {
        app_indent: usize,
        current_app: String,
        chain_indent: usize,
    },
}

struct SnapYamlParser {
    snap_name: Option<String>,
    apps: HashMap<String, Vec<String>>,
    state: SnapYamlState,
}

impl SnapYamlParser {
    fn new() -> Self {
        Self {
            snap_name: None,
            apps: HashMap::new(),
            state: SnapYamlState::TopLevel,
        }
    }

    fn parse_line(&mut self, raw_line: &str) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return;
        }
        let indent = raw_line.len() - raw_line.trim_start_matches(' ').len();
        if indent == 0 {
            self.parse_top_level(trimmed);
            return;
        }

        match std::mem::replace(&mut self.state, SnapYamlState::TopLevel) {
            SnapYamlState::TopLevel => {}
            SnapYamlState::Apps {
                app_indent,
                current_app,
            } => {
                let expected = app_indent.unwrap_or(indent);
                match indent.cmp(&expected) {
                    Ordering::Less => {}
                    Ordering::Equal => self.parse_app_header(expected, current_app, trimmed),
                    Ordering::Greater => {
                        if let Some(app_name) = current_app {
                            self.parse_app_property(expected, app_name, indent, trimmed);
                        } else {
                            self.state = SnapYamlState::Apps {
                                app_indent: Some(expected),
                                current_app: None,
                            };
                        }
                    }
                }
            }
            SnapYamlState::CommandChain {
                app_indent,
                current_app,
                chain_indent,
            } => match indent.cmp(&app_indent) {
                Ordering::Less => {}
                Ordering::Equal => self.parse_app_header(app_indent, Some(current_app), trimmed),
                Ordering::Greater => {
                    if indent >= chain_indent
                        && let Some(item) = trimmed.strip_prefix('-')
                    {
                        self.push_app_commands(&current_app, item);
                        self.state = SnapYamlState::CommandChain {
                            app_indent,
                            current_app,
                            chain_indent,
                        };
                    } else {
                        self.parse_app_property(app_indent, current_app, indent, trimmed);
                    }
                }
            },
        }
    }

    fn parse_top_level(&mut self, trimmed: &str) {
        self.state = SnapYamlState::TopLevel;
        let Some((key, val)) = trimmed.split_once(':') else {
            return;
        };
        let val = unquote_yaml_scalar(val);
        match key.trim() {
            "name" if !val.is_empty() => self.snap_name = Some(val.to_string()),
            "apps" if val.is_empty() => {
                self.state = SnapYamlState::Apps {
                    app_indent: None,
                    current_app: None,
                };
            }
            _ => {}
        }
    }

    fn parse_app_header(
        &mut self,
        app_indent: usize,
        mut current_app: Option<String>,
        trimmed: &str,
    ) {
        if let Some((key, _)) = trimmed.split_once(':') {
            let app_key = unquote_yaml_scalar(key);
            if !app_key.is_empty() {
                self.apps.entry(app_key.to_string()).or_default();
                current_app = Some(app_key.to_string());
            } else {
                current_app = None;
            }
        }
        self.state = SnapYamlState::Apps {
            app_indent: Some(app_indent),
            current_app,
        };
    }

    fn parse_app_property(
        &mut self,
        app_indent: usize,
        app_name: String,
        indent: usize,
        trimmed: &str,
    ) {
        if let Some((key, val)) = trimmed.split_once(':') {
            match key.trim() {
                "command" => self.push_app_commands(&app_name, val),
                "command-chain" => {
                    self.state = SnapYamlState::CommandChain {
                        app_indent,
                        current_app: app_name,
                        chain_indent: indent,
                    };
                    return;
                }
                _ => {}
            }
        }
        self.state = SnapYamlState::Apps {
            app_indent: Some(app_indent),
            current_app: Some(app_name),
        };
    }

    fn push_app_commands(&mut self, app_name: &str, raw: &str) {
        if let Some(cmds) = self.apps.get_mut(app_name) {
            cmds.extend(extract_snap_command_paths(raw));
        }
    }
}

/// Parses `name:` and `apps:` command entries from a Snap `meta/snap.yaml`.
fn parse_snap_yaml(content: &str) -> (Option<String>, HashMap<String, Vec<String>>) {
    let mut parser = SnapYamlParser::new();
    for raw_line in content.lines() {
        parser.parse_line(raw_line);
    }
    (parser.snap_name, parser.apps)
}

fn verify_snap_yaml(
    canonical_rev: &Path,
    pkg: &str,
    app: &str,
    exe_rel: Option<&str>,
    expected_uid: u32,
) -> bool {
    let yaml_path = canonical_rev.join("meta/snap.yaml");
    match fs::metadata(&yaml_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
        Err(_) => return false,
        Ok(meta) if !meta.is_file() || meta.uid() != expected_uid => return false,
        Ok(_) => {}
    }
    let Ok(content) = fs::read_to_string(&yaml_path) else {
        return false;
    };
    let (snap_name, apps) = parse_snap_yaml(&content);
    if snap_name.as_deref().is_some_and(|n| n != pkg) {
        return false;
    }
    let Some(app_cmds) = apps.get(app) else {
        return false;
    };
    if let Some(rel) = exe_rel {
        if app_cmds.iter().any(|c| c == rel) {
            return true;
        }
        if apps
            .iter()
            .any(|(other_app, cmds)| other_app != app && cmds.iter().any(|c| c == rel))
        {
            return false;
        }
    }
    true
}

fn is_approved_snap_base_runtime_exe(path: &str) -> bool {
    for prefix in ["/usr/bin/", "/bin/", "/usr/lib/snapd/"] {
        if let Some(rel) = path.strip_prefix(prefix) {
            return is_safe_relative_path(rel);
        }
    }
    false
}

fn resolve_verified_snap_pkg_dir(
    snap_root: &Path,
    pkg: &str,
    expected_uid: u32,
) -> Option<(String, PathBuf)> {
    let canonical_root = fs::canonicalize(snap_root).ok()?;
    let root_meta = fs::metadata(&canonical_root).ok()?;
    if !root_meta.is_dir() || root_meta.uid() != expected_uid {
        return None;
    }
    let canonical_root_str = canonical_root.to_str()?.to_string();
    let pkg_dir = canonical_root.join(pkg);
    let pkg_meta = fs::metadata(&pkg_dir).ok()?;
    if !pkg_meta.is_dir() || pkg_meta.uid() != expected_uid {
        return None;
    }
    Some((canonical_root_str, pkg_dir))
}

fn index_snap_mounts<'a>(
    entries: &'a [MountInfoEntry<'a>],
) -> (Option<&'a str>, HashMap<&'a str, &'a MountInfoEntry<'a>>) {
    let root_squashfs_dev = entries
        .iter()
        .rev()
        .find(|e| e.mount_point == "/")
        .filter(|e| e.fs_type == "squashfs" && is_mount_readonly(e))
        .map(|e| e.dev);

    // Track the topmost mount per mount point so a later non-squashfs overmount
    // cannot shadow an earlier squashfs mount.
    let mut topmost_by_mp: HashMap<&'a str, &'a MountInfoEntry<'a>> = HashMap::new();
    for entry in entries {
        topmost_by_mp.insert(entry.mount_point.as_str(), entry);
    }
    (root_squashfs_dev, topmost_by_mp)
}

struct SnapMountContext<'a> {
    pkg: &'a str,
    app: &'a str,
    exe: &'a ExeIdentity<'a>,
    exe_dev_id: String,
    pkg_dir: PathBuf,
    snap_prefix_raw: String,
    snap_prefix_canon: String,
    root_squashfs_dev: Option<&'a str>,
    expected_uid: u32,
}

fn verify_snap_mount_revision(entry: &MountInfoEntry<'_>, ctx: &SnapMountContext<'_>) -> bool {
    if entry.fs_type != "squashfs" || !is_mount_readonly(entry) {
        return false;
    }
    let Some(rev) = entry
        .mount_point
        .strip_prefix(&ctx.snap_prefix_raw)
        .or_else(|| entry.mount_point.strip_prefix(&ctx.snap_prefix_canon))
    else {
        return false;
    };
    if rev.is_empty() || rev.contains('/') || rev == "." || rev == ".." {
        return false;
    }
    let Ok(canonical_rev) = fs::canonicalize(ctx.pkg_dir.join(rev)) else {
        return false;
    };
    if !canonical_rev.starts_with(&ctx.pkg_dir) {
        return false;
    }
    let Ok(rev_meta) = fs::metadata(&canonical_rev) else {
        return false;
    };
    if !rev_meta.is_dir() || rev_meta.uid() != ctx.expected_uid {
        return false;
    }

    let rev_prefix_raw = format!("{}{rev}/", ctx.snap_prefix_raw);
    let rev_prefix_canon = format!("{}{rev}/", ctx.snap_prefix_canon);
    let rev_match = ctx
        .exe
        .path
        .strip_prefix(&rev_prefix_raw)
        .map(|rel| (&rev_prefix_raw, rel))
        .or_else(|| {
            ctx.exe
                .path
                .strip_prefix(&rev_prefix_canon)
                .map(|rel| (&rev_prefix_canon, rel))
        });
    if let Some((prefix, rel)) = rev_match {
        return verify_exe_in_host_tree(ctx.exe, prefix, &canonical_rev, ctx.expected_uid)
            && verify_snap_yaml(
                &canonical_rev,
                ctx.pkg,
                ctx.app,
                Some(rel),
                ctx.expected_uid,
            );
    }

    ctx.root_squashfs_dev.is_some_and(|squashfs_root_dev| {
        is_approved_snap_base_runtime_exe(ctx.exe.path)
            && ctx.exe_dev_id == squashfs_root_dev
            && verify_snap_yaml(&canonical_rev, ctx.pkg, ctx.app, None, ctx.expected_uid)
    })
}

fn verify_snap_sandbox(
    pkg: &str,
    app: &str,
    exe: &ExeIdentity<'_>,
    mountinfo: &str,
    snap_root: &Path,
    expected_uid: u32,
) -> bool {
    if !exe.system_exe || parse_snap_app_id(&format!("{pkg}_{app}")).is_none() {
        return false;
    }
    let Some((canonical_root_str, pkg_dir)) =
        resolve_verified_snap_pkg_dir(snap_root, pkg, expected_uid)
    else {
        return false;
    };

    let entries = parse_mountinfo(mountinfo);
    let (root_squashfs_dev, topmost_by_mp) = index_snap_mounts(&entries);
    let ctx = SnapMountContext {
        pkg,
        app,
        exe,
        exe_dev_id: format_dev_id(exe.dev),
        pkg_dir,
        snap_prefix_raw: format!("/snap/{pkg}/"),
        snap_prefix_canon: format!("{canonical_root_str}/{pkg}/"),
        root_squashfs_dev,
        expected_uid,
    };

    topmost_by_mp
        .values()
        .any(|entry| verify_snap_mount_revision(entry, &ctx))
}

/// Maximum bytes read from a sandboxed process's `/.flatpak-info` file.
const MAX_FLATPAK_INFO_BYTES: u64 = 64 * 1024;

/// Opens `path` without following symlinks or blocking, verifies via `fstat`
/// that it is a regular file no larger than `max_bytes`, and reads at most
/// `max_bytes` of valid UTF-8.
fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn verify_sandbox_from_proc(base: &str, cgroup: &str, exe: &ExeIdentity<'_>) -> Option<String> {
    let unit = app_unit_from_cgroup(cgroup)?;
    let app_id = app_id_from_cgroup(cgroup)?;
    if unit.starts_with("app-flatpak-") {
        if !is_valid_flatpak_app_id(&app_id) {
            return None;
        }
        let flatpak_info_path = PathBuf::from(format!("{base}/root/.flatpak-info"));
        let flatpak_info = read_regular_file_bounded(&flatpak_info_path, MAX_FLATPAK_INFO_BYTES)?;
        let mountinfo = fs::read_to_string(format!("{base}/mountinfo")).ok()?;
        let proc_root_app = PathBuf::from(format!("{base}/root/app"));
        verify_flatpak_sandbox(
            &app_id,
            exe,
            &flatpak_info,
            &mountinfo,
            Path::new("/var/lib/flatpak"),
            Some(&proc_root_app),
            0,
        )
        .then(|| format!("{FLATPAK_PREFIX}{app_id}"))
    } else if unit.starts_with("snap.") && unit.ends_with(".scope") {
        let (pkg, app) = parse_snap_app_id(&app_id)?;
        let mountinfo = fs::read_to_string(format!("{base}/mountinfo")).ok()?;
        verify_snap_sandbox(pkg, app, exe, &mountinfo, Path::new("/snap"), 0)
            .then(|| format!("{SNAP_PREFIX}{pkg}_{app}"))
    } else {
        None
    }
}

fn build_proc_details(
    pid: u32,
    base: &str,
    uid: u32,
    uid_min: u32,
    (comm, ppid, start_time): (String, u32, u64),
    exec: &LiveExec,
) -> Proc {
    let exe = exec
        .exe_link
        .to_string_lossy()
        .trim_end_matches(" (deleted)")
        .to_string();
    // Derived from the kernel's link metadata to the running file, so a rename
    // or a replaced file can't lie about who owns it.
    let system_exe = exec.exe_uid == 0;
    let argv0 = String::from_utf8_lossy(exec.cmdline.split(|b| *b == 0).next().unwrap_or_default())
        .to_string();
    let cgroup = fs::read_to_string(format!("{base}/cgroup")).unwrap_or_default();
    let exe_identity = ExeIdentity {
        path: &exe,
        system_exe,
        dev: exec.exe_dev,
        ino: exec.exe_ino,
    };
    let verified_sandbox_id = verify_sandbox_from_proc(base, &cgroup, &exe_identity);
    Proc {
        pid,
        ppid,
        privileged: !is_user_account(uid, uid_min),
        comm,
        exe,
        system_exe,
        argv0,
        cmdline: String::from_utf8_lossy(&exec.cmdline)
            .split('\0')
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        app_id: app_id_from_cgroup(&cgroup),
        app_unit: app_unit_from_cgroup(&cgroup).map(str::to_string),
        verified_sandbox_id,
        mnt_ns: exec.mnt_ns,
        start_time,
    }
}

#[cfg(test)]
pub fn read_proc(pid: u32, uid_min: u32) -> Option<Proc> {
    let base = format!("/proc/{pid}");
    let uid = fs::metadata(&base).ok()?.uid();
    let stat = fs::read_to_string(format!("{base}/stat")).ok()?;
    let stat_fields = parse_stat(&stat)?;
    let exec = LiveExec::read(&base)?;
    Some(build_proc_details(
        pid,
        &base,
        uid,
        uid_min,
        stat_fields,
        &exec,
    ))
}

#[cfg(test)]
mod tests;
