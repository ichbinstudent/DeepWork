//! Reading processes from `/proc`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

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
