//! Reading processes from `/proc`.

use deepwork_core::Held;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use deepwork_core::procinfo::{app_id_from_cgroup, app_unit_from_cgroup};

use super::sandbox::{Exe, verified_id};
use crate::platform::ProcessTable;
use crate::procs::Proc;

/// What a process runs. `execve(2)` can change it while the process and even
/// its short name stay the same.
#[derive(PartialEq)]
struct Exec {
    link: PathBuf,
    /// Device and inode of the program.
    file: (u64, u64),
    uid: u32,
    mnt_ns: Option<u64>,
    cmdline: Vec<u8>,
}

impl Exec {
    fn read(base: &str) -> Option<Self> {
        let exe = format!("{base}/exe");
        let meta = fs::metadata(&exe).ok()?;
        let mnt_ns = fs::metadata(format!("{base}/ns/mnt")).ok();
        Some(Self {
            link: fs::read_link(&exe).ok()?,
            file: (meta.dev(), meta.ino()),
            uid: meta.uid(),
            mnt_ns: mnt_ns.map(|m| m.ino()),
            cmdline: fs::read(format!("{base}/cmdline")).unwrap_or_default(),
        })
    }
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
    /// The desktop ids in it, as of its last change.
    system: Mutex<(Option<SystemTime>, HashSet<String>)>,
    /// People's processes in the last list. The ones that haven't changed
    /// aren't looked up again.
    known: Mutex<HashMap<u32, (Exec, Proc)>>,
}

impl ProcFs {
    pub fn new(uid_min: u32, autostart: PathBuf) -> Self {
        Self {
            uid_min,
            autostart,
            system: Mutex::default(),
            known: Mutex::default(),
        }
    }

    /// Whether `p` still runs, and hasn't left its id to another process.
    fn is_running(&self, p: &Proc) -> bool {
        identity(p.pid).is_some_and(|now| {
            p.start_time != 0
                && now.start_time == p.start_time
                && is_user_account(now.uid, self.uid_min)
        })
    }
}

/// Whether `uid` belongs to a person rather than to root or a service.
pub fn is_user_account(uid: u32, uid_min: u32) -> bool {
    // systemd's DynamicUser= range, nobody, and the 16-bit "no user" id.
    uid != 0 && uid >= uid_min && !matches!(uid, 61184..=65519 | 65534..=65535)
}

/// Opens a process (`O_CLOEXEC` is set by the kernel).
fn pidfd_open(pid: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: plain syscall; a non-negative return value is a newly opened fd owned by us.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) };
    match RawFd::try_from(fd) {
        // SAFETY: as above.
        Ok(fd) if fd >= 0 => Ok(unsafe { OwnedFd::from_raw_fd(fd) }),
        _ => Err(io::Error::last_os_error()),
    }
}

impl ProcessTable for ProcFs {
    fn list(&self) -> Vec<Proc> {
        let Ok(dir) = fs::read_dir("/proc") else {
            return vec![];
        };
        let mut system = self.system.lock().held();
        let changed = fs::metadata(&self.autostart)
            .and_then(|m| m.modified())
            .ok();
        if system.0 != changed {
            let files = fs::read_dir(&self.autostart)
                .into_iter()
                .flatten()
                .flatten();
            let ids = files.filter_map(|file| {
                let name = file.file_name().into_string().ok()?;
                Some(name.strip_suffix(".desktop")?.to_lowercase())
            });
            *system = (changed, ids.collect());
        }
        let mut known = self.known.lock().held();
        let processes = dir.filter_map(|entry| {
            let now = identity(entry.ok()?.file_name().to_str()?.parse().ok()?)?;
            if !is_user_account(now.uid, self.uid_min) {
                return None;
            }
            let base = format!("/proc/{}", now.pid);
            let exec = Exec::read(&base)?;
            let proc = match known.remove(&now.pid) {
                Some((before, proc))
                    if before == exec
                        && proc.start_time == now.start_time
                        && proc.comm == now.comm =>
                {
                    Proc {
                        ppid: now.ppid,
                        ..proc
                    }
                }
                _ => describe(now, &base, &exec),
            };
            Some((proc.pid, (exec, proc)))
        });
        let processes = processes.collect();
        *known = processes;
        let processes = known.values().map(|(_, proc)| {
            let mut proc = proc.clone();
            // Only an administrator's program: others can claim any id.
            let id = proc.app_id.as_ref().filter(|_| proc.system_exe);
            if id.is_some_and(|id| system.1.contains(&id.to_lowercase())) {
                proc.app_unit = None;
            }
            proc
        });
        processes.collect()
    }

    fn knows_apps(&self) -> bool {
        true
    }

    fn terminate(&self, processes: &[Proc], force: bool) {
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        for p in processes {
            let Some(pid) = libc::pid_t::try_from(p.pid).ok().filter(|pid| *pid > 0) else {
                continue;
            };
            // While it's open, no other process can get its id.
            let process = pidfd_open(pid);
            let too_old = |err: &io::Error| err.raw_os_error() == Some(libc::ENOSYS);
            if process.as_ref().is_err_and(|err| !too_old(err)) || !self.is_running(p) {
                continue;
            }
            match process {
                // SAFETY: a valid pidfd, and no `siginfo_t`, which is allowed.
                Ok(fd) => unsafe {
                    let info = std::ptr::null::<libc::siginfo_t>();
                    let (fd, flags) = (fd.as_raw_fd(), 0 as libc::c_uint);
                    libc::syscall(libc::SYS_pidfd_send_signal, fd, signal, info, flags);
                },
                // SAFETY: `pid > 0`, a single process.
                Err(_) => unsafe {
                    libc::kill(pid, signal);
                },
            }
        }
    }
}

/// `(comm, ppid, start_time)` from `/proc/<pid>/stat`.
fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
    let (_, stat) = stat.split_once('(')?;
    let (comm, stat) = stat.rsplit_once(')')?;
    // The first field is the state, then come `ppid` and, as the 20th,
    // `starttime`.
    let mut fields = stat.split_whitespace();
    let ppid = fields.nth(1)?.parse().ok()?;
    let start_time = fields.nth(17)?.parse().ok()?;
    Some((comm.trim_end().to_string(), ppid, start_time))
}

struct Identity {
    pid: u32,
    uid: u32,
    comm: String,
    ppid: u32,
    start_time: u64,
}

fn identity(pid: u32) -> Option<Identity> {
    let base = format!("/proc/{pid}");
    // The folder belongs to the process's effective user even when the program
    // made itself non-dumpable (only the files in it turn root's then), so a
    // program can't make itself look like a service.
    let uid = fs::metadata(&base).ok()?.uid();
    let stat = fs::read_to_string(format!("{base}/stat")).ok()?;
    let (comm, ppid, start_time) = parse_stat(&stat)?;
    Some(Identity {
        pid,
        uid,
        comm,
        ppid,
        start_time,
    })
}

/// The rest of what there is to know about a person's process.
fn describe(now: Identity, base: &str, exec: &Exec) -> Proc {
    let link = exec.link.to_string_lossy();
    let exe = link.strip_suffix(" (deleted)").unwrap_or(&link).to_string();
    let cgroup = fs::read_to_string(format!("{base}/cgroup")).unwrap_or_default();
    let cmdline = String::from_utf8_lossy(&exec.cmdline);
    let mut args = cmdline.split('\0');
    let argv0 = args.clone().next().unwrap_or_default().to_string();
    // The owner of the running file, so a rename or a replaced file can't lie
    // about it.
    let system_exe = exec.uid == 0;
    let file = Exe {
        path: &exe,
        system: system_exe,
        file: exec.file,
    };
    Proc {
        pid: now.pid,
        ppid: now.ppid,
        privileged: false,
        comm: now.comm,
        system_exe,
        argv0,
        cmdline: args
            .by_ref()
            .filter(|arg| !arg.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        app_id: app_id_from_cgroup(&cgroup),
        app_unit: app_unit_from_cgroup(&cgroup).map(str::to_string),
        verified_sandbox_id: verified_id(base, &cgroup, &file),
        mnt_ns: exec.mnt_ns,
        start_time: now.start_time,
        exe,
    }
}

/// Reads a small file that a person may have put there: not through a link,
/// not forever, and without waiting for anything.
pub fn read_small_file(path: &Path) -> Option<(fs::Metadata, Vec<u8>)> {
    const MOST: u64 = 64 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    let mut content = Vec::new();
    if meta.is_file() {
        file.take(MOST + 1).read_to_end(&mut content).ok()?;
    }
    (meta.is_file() && content.len() as u64 <= MOST).then_some((meta, content))
}

#[cfg(test)]
mod tests;
