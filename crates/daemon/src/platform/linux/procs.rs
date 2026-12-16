//! Reading processes from `/proc`.

use std::collections::HashSet;
use std::fs;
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
}

impl ProcFs {
    pub fn new(uid_min: u32, autostart: PathBuf) -> Self {
        Self {
            uid_min,
            autostart,
            autostart_cache: Mutex::new(None),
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

impl ProcessTable for ProcFs {
    fn list(&self) -> Vec<Proc> {
        let Ok(dir) = fs::read_dir("/proc") else {
            return vec![];
        };
        let system = self.system_autostart();
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| read_proc(pid, self.uid_min))
            .map(|mut p| {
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
            // SAFETY: plain system call.
            unsafe { libc::kill(p.pid as libc::pid_t, sig) };
        }
    }
}

pub fn read_proc(pid: u32, uid_min: u32) -> Option<Proc> {
    let base = format!("/proc/{pid}");
    // The folder belongs to the process's effective user even when the
    // program made itself non-dumpable (only the files in it turn root's
    // then), so a program can't make itself look like a service.
    let uid = fs::metadata(&base).ok()?.uid();
    let exe = fs::read_link(format!("{base}/exe"))
        .ok()?
        .to_string_lossy()
        .trim_end_matches(" (deleted)")
        .to_string();
    // The kernel's link to the running file, so a rename or a replaced file
    // can't lie about who owns it.
    let system_exe = fs::metadata(format!("{base}/exe")).is_ok_and(|m| m.uid() == 0);
    let comm = fs::read_to_string(format!("{base}/comm"))
        .ok()?
        .trim_end()
        .to_string();
    let cmdline = fs::read(format!("{base}/cmdline")).unwrap_or_default();
    let argv0 =
        String::from_utf8_lossy(cmdline.split(|b| *b == 0).next().unwrap_or_default()).to_string();
    let cgroup = fs::read_to_string(format!("{base}/cgroup")).unwrap_or_default();
    let stat = fs::read_to_string(format!("{base}/stat")).unwrap_or_default();
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest.split_whitespace().collect())
        .unwrap_or_default();
    let field = |i: usize| fields.get(i).and_then(|s| s.parse::<u64>().ok());
    let ppid = field(1).and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
    let start_time = field(19).unwrap_or(0);
    Some(Proc {
        pid,
        ppid,
        privileged: !is_user_account(uid, uid_min),
        comm,
        exe,
        system_exe,
        argv0,
        cmdline: String::from_utf8_lossy(&cmdline)
            .split('\0')
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        app_id: app_id_from_cgroup(&cgroup),
        app_unit: app_unit_from_cgroup(&cgroup).map(str::to_string),
        start_time,
    })
}

#[cfg(test)]
mod tests;
