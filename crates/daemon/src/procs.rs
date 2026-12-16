//! Matching processes against block rules and closing them. Listing and
//! signalling processes is the platform's job ([`ProcessTable`]).

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use deepwork_core::model::is_canonical_linux_path;
use deepwork_core::model::{CMD_PREFIX, is_protected_process};

use crate::platform::ProcessTable;

#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub pid: u32,
    /// The parent process (0 if unknown).
    pub ppid: u32,
    /// Runs as root / SYSTEM or a system account (a service), not as a
    /// person's user account. Such processes are never closed.
    pub privileged: bool,
    /// Short process name. A process can change its own, so it is only used
    /// to find matches, never to spare a process.
    pub comm: String,
    pub exe: String,
    /// The executable file belongs to an administrator (it was installed,
    /// not put there by a user). Only then does a protected name such as
    /// `bash` or `systemd` spare the process.
    pub system_exe: bool,
    pub argv0: String,
    /// Full command line, arguments separated by spaces.
    pub cmdline: String,
    /// Desktop app id: the systemd scope on Linux (flatpak, GNOME, KDE
    /// launchers), the bundle id on macOS, the package family on Windows.
    pub app_id: Option<String>,
    /// The running app this process is part of, if the desktop started it as
    /// one (on Linux its systemd `app-*` unit). `None` for the desktop's own
    /// processes, services, and parts of the system started at login. Blocks
    /// that allow only some apps close the others by this.
    pub app_unit: Option<String>,
    /// Tells a reused pid apart from the original process.
    pub start_time: u64,
}

/// Last path component, for `/` and `\` paths.
fn basename(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

/// Process names compare without case and without a Windows `.exe`.
fn same_name(a: &str, b: &str) -> bool {
    let strip = |s: &str| {
        let s = s.to_lowercase();
        s.strip_suffix(".exe").map(str::to_string).unwrap_or(s)
    };
    strip(a) == strip(b)
}

/// Windows paths (`C:\...`) and macOS's don't care about case.
fn same_path(a: &str, b: &str) -> bool {
    if b.starts_with('/') && !cfg!(target_os = "macos") {
        a == b
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

fn is_path(rule: &str) -> bool {
    rule.starts_with('/') || rule.get(1..3) == Some(":\\")
}

pub fn matches(rule: &str, p: &Proc) -> bool {
    if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
        return !needle.is_empty() && p.cmdline.to_lowercase().contains(&needle.to_lowercase());
    }
    if is_path(rule) {
        return [&p.exe, &p.argv0].iter().any(|path| same_path(path, rule));
    }
    let r = rule.to_lowercase();
    let comm = p.comm.to_lowercase();
    // Linux truncates command names to 15 characters.
    if same_name(&comm, &r) || (comm.len() == 15 && r.len() > 15 && r.starts_with(&comm)) {
        return true;
    }
    [basename(&p.exe), basename(&p.argv0)]
        .iter()
        .any(|n| same_name(n, &r))
        || p.app_id.as_deref().is_some_and(|id| id.to_lowercase() == r)
}

/// Like [`matches`], but for sparing an app in an allow-only block: ignores
/// self-modifiable `comm` and `argv0` so another program can't borrow an
/// allowed app's name. On Linux, requires a root-owned executable whose
/// canonical `/proc/<pid>/exe` path exactly matches the rule.
#[cfg(target_os = "linux")]
fn matches_allowed(rule: &str, p: &Proc) -> bool {
    p.system_exe && is_canonical_linux_path(rule) && p.exe == rule
}

/// Like [`matches`], but for sparing an app in an allow-only block: ignores
/// self-modifiable `comm` and `argv0` so another program can't borrow an
/// allowed app's name.
#[cfg(not(target_os = "linux"))]
fn matches_allowed(rule: &str, p: &Proc) -> bool {
    if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
        return !needle.is_empty() && p.cmdline.to_lowercase().contains(&needle.to_lowercase());
    }
    if is_path(rule) {
        return same_path(&p.exe, rule);
    }
    let r = rule.to_lowercase();
    same_name(basename(&p.exe), &r) || p.app_id.as_deref().is_some_and(|id| id.to_lowercase() == r)
}

/// What enforcing blocks want closed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppRules {
    /// `(rule, block name)`: close what matches the rule.
    pub block: Vec<(String, String)>,
    /// `(allowed rules, block name)`: close every app none of the rules allow.
    pub allow_only: Vec<(Vec<String>, String)>,
}

impl AppRules {
    pub fn is_empty(&self) -> bool {
        self.block.is_empty() && self.allow_only.is_empty()
    }
}

/// Which apps an allow-only block lets run: those a rule matches, with every
/// process of their app unit and everything they started. Only processes
/// that are part of an app pass allowance on to their children, so the
/// desktop that started an app doesn't make all its apps allowed.
struct Allowed<'a> {
    by_pid: &'a HashMap<u32, &'a Proc>,
    units: HashSet<&'a str>,
    memo: HashMap<u32, bool>,
}

impl<'a> Allowed<'a> {
    fn new(rules: &'a [String], by_pid: &'a HashMap<u32, &'a Proc>) -> Self {
        let units = by_pid
            .values()
            .filter(|p| rules.iter().any(|r| matches_allowed(r, p)))
            .filter_map(|p| p.app_unit.as_deref())
            .collect();
        Self {
            by_pid,
            units,
            memo: HashMap::new(),
        }
    }

    fn allows(&mut self, p: &Proc) -> bool {
        let mut chain = vec![];
        let mut pid = p.pid;
        let mut decided = None;
        // Bounded, in case parent ids form a loop (pids get reused).
        for _ in 0..64 {
            if let Some(&known) = self.memo.get(&pid) {
                decided = Some(known);
                break;
            }
            let Some(q) = self.by_pid.get(&pid).copied() else {
                decided = Some(false);
                break;
            };
            chain.push(pid);
            match self.check(q) {
                ControlFlow::Break(v) => {
                    decided = Some(v);
                    break;
                }
                ControlFlow::Continue(()) => pid = q.ppid,
            }
        }
        if let Some(verdict) = decided {
            for pid in chain {
                self.memo.insert(pid, verdict);
            }
            verdict
        } else {
            false
        }
    }

    /// Whether `q` decides it: allowed itself, or not part of an app.
    fn check(&self, q: &Proc) -> ControlFlow<bool> {
        let Some(unit) = q.app_unit.as_deref() else {
            return ControlFlow::Break(false);
        };
        if self.units.contains(unit) {
            ControlFlow::Break(true)
        } else if q.ppid <= 1 || q.ppid == q.pid {
            ControlFlow::Break(false)
        } else {
            ControlFlow::Continue(())
        }
    }
}

/// Closes matching processes: politely first, forcefully if they linger.
pub struct Killer {
    table: Box<dyn ProcessTable>,
    own_pid: u32,
    pending: HashMap<u32, (Instant, u64)>,
    last_report: HashMap<String, Instant>,
}

impl Killer {
    pub fn new(table: Box<dyn ProcessTable>) -> Self {
        Self {
            table,
            own_pid: std::process::id(),
            pending: HashMap::new(),
            last_report: HashMap::new(),
        }
    }

    pub fn knows_apps(&self) -> bool {
        self.table.knows_apps()
    }

    /// Returns newly blocked `(app, block)` pairs worth reporting.
    pub fn enforce(&mut self, rules: &AppRules) -> Vec<(String, String)> {
        if rules.is_empty() {
            self.pending.clear();
            return vec![];
        }
        let mut seen = HashSet::new();
        let mut report = Vec::new();
        let (mut quit, mut kill) = (vec![], vec![]);
        let all = self.table.list();
        let by_pid: HashMap<u32, &Proc> = all.iter().map(|p| (p.pid, p)).collect();
        let mut allowed: Vec<(Allowed, &str)> = rules
            .allow_only
            .iter()
            .map(|(r, block)| (Allowed::new(r, &by_pid), block.as_str()))
            .collect();
        for p in &all {
            if p.pid <= 1 || p.pid == self.own_pid || p.privileged {
                continue;
            }
            // Elsewhere users choose the app id themselves.
            let package = if cfg!(windows) {
                p.app_id.as_deref()
            } else {
                None
            };
            if p.system_exe
                && (is_protected_process(basename(&p.exe))
                    || package.is_some_and(is_protected_process))
            {
                continue;
            }
            let blocked = rules
                .block
                .iter()
                .find(|(r, _)| matches(r, p))
                .map(|(rule, block)| (rule.to_lowercase(), display_name(rule, p), block.as_str()));
            let blocked = blocked.or_else(|| {
                p.app_unit.as_ref()?;
                let block = allowed
                    .iter_mut()
                    .find_map(|(a, block)| (!a.allows(p)).then_some(*block))?;
                let name = app_name(p);
                Some((format!("app:{}", name.to_lowercase()), name, block))
            });
            let Some((key, name, block)) = blocked else {
                continue;
            };
            seen.insert(p.pid);
            match self.pending.get(&p.pid) {
                Some((at, st)) if *st == p.start_time => {
                    if at.elapsed() > self.table.grace() {
                        kill.push(p.clone());
                    }
                }
                _ => {
                    self.pending.insert(p.pid, (Instant::now(), p.start_time));
                    let recent = self
                        .last_report
                        .get(&key)
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(10));
                    if !recent {
                        self.last_report.insert(key, Instant::now());
                        report.push((name, block.to_string()));
                    }
                    quit.push(p.clone());
                }
            }
        }
        for (processes, force) in [(quit, false), (kill, true)] {
            if !processes.is_empty() {
                self.table.terminate(&processes, force);
            }
        }
        self.pending.retain(|pid, _| seen.contains(pid));
        report
    }
}

/// What to call an app that no rule names: its app id's last part, or its
/// process name.
fn app_name(p: &Proc) -> String {
    p.app_id
        .as_deref()
        .map(|id| id.rsplit('.').next().unwrap_or(id).to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| p.comm.clone())
}

fn display_name(rule: &str, p: &Proc) -> String {
    if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
        format!("{} ({needle})", p.comm)
    } else if is_path(rule) {
        basename(rule).to_string()
    } else if p
        .app_id
        .as_deref()
        .is_some_and(|id| id.eq_ignore_ascii_case(rule))
    {
        rule.rsplit('.').next().unwrap_or(rule).to_string()
    } else {
        rule.to_string()
    }
}

#[cfg(test)]
mod tests;
