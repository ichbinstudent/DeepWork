//! Reading processes from `/proc`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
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

/// Live executable identity and raw command line used to revalidate cached
/// process entries across `execve(2)`.
#[derive(PartialEq, Eq)]
struct LiveExec {
    exe_link: PathBuf,
    exe_dev: u64,
    exe_ino: u64,
    exe_uid: u32,
    cmdline: Vec<u8>,
}

impl LiveExec {
    fn read(base: &str) -> Option<Self> {
        let exe_path = format!("{base}/exe");
        let exe_meta = fs::metadata(&exe_path).ok()?;
        let exe_link = fs::read_link(&exe_path).ok()?;
        let cmdline = fs::read(format!("{base}/cmdline")).unwrap_or_default();
        Some(Self {
            exe_link,
            exe_dev: exe_meta.dev(),
            exe_ino: exe_meta.ino(),
            exe_uid: exe_meta.uid(),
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

fn verify_flatpak_sandbox(
    app_id: &str,
    flatpak_info: &str,
    mountinfo: &str,
    flatpak_root: &Path,
    proc_root_app: Option<&Path>,
    expected_uid: u32,
) -> bool {
    if !is_valid_flatpak_app_id(app_id) || flatpak_info_app_name(flatpak_info) != Some(app_id) {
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
    let expected_prefix = format!("{canonical_root_str}/app/{app_id}/");
    let separate_fs_prefix = format!("/app/{app_id}/");
    let root_dev_id = format!(
        "{}:{}",
        libc::major(root_meta.dev()),
        libc::minor(root_meta.dev())
    );

    for entry in parse_mountinfo(mountinfo) {
        if entry.mount_point != "/app" || is_untrusted_fs(entry.fs_type) {
            continue;
        }
        let effective_root = strip_btrfs_subvol(&entry.root, entry.super_options);
        let rel = if let Some(r) = effective_root.strip_prefix(&expected_prefix) {
            Some(r)
        } else if entry.dev == root_dev_id {
            effective_root.strip_prefix(&separate_fs_prefix)
        } else {
            None
        };
        let Some(rel) = rel else {
            continue;
        };
        if rel.is_empty()
            || rel
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            continue;
        }
        let host_path = canonical_root.join("app").join(app_id).join(rel);
        let Ok(canonical_host) = fs::canonicalize(&host_path) else {
            continue;
        };
        if !canonical_host.starts_with(&canonical_root) {
            continue;
        }
        let Ok(host_meta) = fs::metadata(&canonical_host) else {
            continue;
        };
        if !host_meta.is_dir() || host_meta.uid() != expected_uid {
            continue;
        }
        if let Some(proc_app) = proc_root_app {
            let Ok(proc_meta) = fs::metadata(proc_app) else {
                continue;
            };
            if !proc_meta.is_dir()
                || proc_meta.uid() != expected_uid
                || proc_meta.dev() != host_meta.dev()
                || proc_meta.ino() != host_meta.ino()
            {
                continue;
            }
        }
        return true;
    }
    false
}

fn verify_snap_sandbox(
    pkg: &str,
    app: &str,
    exe: &str,
    system_exe: bool,
    mountinfo: &str,
    snap_root: &Path,
    expected_uid: u32,
) -> bool {
    if parse_snap_app_id(&format!("{pkg}_{app}")).is_none() {
        return false;
    }
    let Ok(canonical_root) = fs::canonicalize(snap_root) else {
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
    let pkg_dir = canonical_root.join(pkg);
    let Ok(pkg_meta) = fs::metadata(&pkg_dir) else {
        return false;
    };
    if !pkg_meta.is_dir() || pkg_meta.uid() != expected_uid {
        return false;
    }

    let entries = parse_mountinfo(mountinfo);
    let has_squashfs_root = entries
        .iter()
        .any(|e| e.mount_point == "/" && e.fs_type == "squashfs");
    let snap_prefix_raw = format!("/snap/{pkg}/");
    let snap_prefix_canon = format!("{canonical_root_str}/{pkg}/");
    let exe_in_snap =
        system_exe && (exe.starts_with(&snap_prefix_raw) || exe.starts_with(&snap_prefix_canon));
    // Require either a strict snap squashfs root mount or a root-owned binary
    // executing directly from the snap's mount tree so a spoofed user scope on
    // a host with snaps installed cannot inherit host mounts.
    if !has_squashfs_root && !exe_in_snap {
        return false;
    }

    for entry in entries {
        if entry.fs_type != "squashfs" {
            continue;
        }
        let rev = entry
            .mount_point
            .strip_prefix(&snap_prefix_raw)
            .or_else(|| entry.mount_point.strip_prefix(&snap_prefix_canon));
        let Some(rev) = rev else {
            continue;
        };
        if rev.is_empty() || rev.contains('/') || rev == "." || rev == ".." {
            continue;
        }
        let host_rev = pkg_dir.join(rev);
        let Ok(canonical_rev) = fs::canonicalize(&host_rev) else {
            continue;
        };
        if !canonical_rev.starts_with(&pkg_dir) {
            continue;
        }
        let Ok(rev_meta) = fs::metadata(&canonical_rev) else {
            continue;
        };
        if rev_meta.is_dir() && rev_meta.uid() == expected_uid {
            return true;
        }
    }
    false
}

fn verify_sandbox_from_proc(
    base: &str,
    cgroup: &str,
    exe: &str,
    system_exe: bool,
) -> Option<String> {
    let unit = app_unit_from_cgroup(cgroup)?;
    let app_id = app_id_from_cgroup(cgroup)?;
    if unit.starts_with("app-flatpak-") {
        let flatpak_info = fs::read_to_string(format!("{base}/root/.flatpak-info")).ok()?;
        let mountinfo = fs::read_to_string(format!("{base}/mountinfo")).ok()?;
        let proc_root_app = PathBuf::from(format!("{base}/root/app"));
        verify_flatpak_sandbox(
            &app_id,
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
        verify_snap_sandbox(pkg, app, exe, system_exe, &mountinfo, Path::new("/snap"), 0)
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
    let verified_sandbox_id = verify_sandbox_from_proc(base, &cgroup, &exe, system_exe);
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
