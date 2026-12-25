//! Matching processes against block rules and closing them. Listing and
//! signalling processes is the platform's job ([`ProcessTable`]).

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use deepwork_core::model::{CMD_PREFIX, is_protected_process};
#[cfg(target_os = "linux")]
use deepwork_core::model::{LinuxAllowRule, parse_linux_allow_rule};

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
    /// Kernel-verified sandbox allow rule on Linux (`flatpak:<app_id>` or
    /// `snap:<pkg>_<app>`), populated only after confirming cgroup scope,
    /// sandbox metadata, and root-owned backing mounts.
    #[cfg(target_os = "linux")]
    pub verified_sandbox_id: Option<String>,
    /// Mount namespace inode on Linux (from `/proc/<pid>/ns/mnt`), used to
    /// ensure sandbox child-process allowance stays within the verified
    /// sandbox's mount namespace.
    #[cfg(target_os = "linux")]
    pub mnt_ns: Option<u64>,
    /// Tells a reused pid apart from the original process.
    pub start_time: u64,
}

/// Last path component, for `/` and `\` paths.
fn basename(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

fn strip_exe(lower: &str) -> &str {
    lower.strip_suffix(".exe").unwrap_or(lower)
}

/// Process names compare without case and without a Windows `.exe`.
fn normalize_name(s: &str) -> String {
    let lower = s.to_lowercase();
    lower
        .strip_suffix(".exe")
        .map(str::to_string)
        .unwrap_or(lower)
}

fn is_path(rule: &str) -> bool {
    rule.starts_with('/') || rule.get(1..3) == Some(":\\")
}

/// Windows paths (`C:\...`) and macOS's don't care about case.
fn is_case_sensitive_path(rule: &str) -> bool {
    rule.starts_with('/') && !cfg!(target_os = "macos")
}

#[cfg(test)]
pub fn matches(rule: &str, p: &Proc) -> bool {
    if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
        return !needle.is_empty() && p.cmdline.to_lowercase().contains(&needle.to_lowercase());
    }
    if is_path(rule) {
        if is_case_sensitive_path(rule) {
            return p.exe == rule || p.argv0 == rule;
        }
        let rule_lower = rule.to_lowercase();
        return p.exe.to_lowercase() == rule_lower || p.argv0.to_lowercase() == rule_lower;
    }
    let r = rule.to_lowercase();
    let r_name = strip_exe(&r);
    let comm = p.comm.to_lowercase();
    // Linux truncates command names to 15 characters.
    if strip_exe(&comm) == r_name || (comm.len() == 15 && r.len() > 15 && r.starts_with(&comm)) {
        return true;
    }
    [basename(&p.exe), basename(&p.argv0)]
        .iter()
        .any(|n| strip_exe(&n.to_lowercase()) == r_name)
        || p.app_id.as_deref().is_some_and(|id| id.to_lowercase() == r)
}

/// Per-tick normalized fields for a [`Proc`], computed once instead of once
/// per `(proc, rule)` pair.
struct NormalizedProc {
    comm_lower: String,
    exe_name: String,
    argv0_name: String,
    app_id_lower: Option<String>,
    exe_lower: Option<String>,
    argv0_lower: Option<String>,
    cmdline_lower: Option<String>,
}

impl NormalizedProc {
    fn new(p: &Proc, needs_ci_paths: bool, needs_cmdline: bool) -> Self {
        Self {
            comm_lower: p.comm.to_lowercase(),
            exe_name: normalize_name(basename(&p.exe)),
            argv0_name: normalize_name(basename(&p.argv0)),
            app_id_lower: p.app_id.as_deref().map(str::to_lowercase),
            exe_lower: needs_ci_paths.then(|| p.exe.to_lowercase()),
            argv0_lower: needs_ci_paths.then(|| p.argv0.to_lowercase()),
            cmdline_lower: needs_cmdline.then(|| p.cmdline.to_lowercase()),
        }
    }

    fn comm_name(&self) -> &str {
        strip_exe(&self.comm_lower)
    }
}

/// Lazily yields a [`NormalizedProc`] for a single process, reusing a
/// precomputed entry when available and computing at most once on demand.
struct LazyNormalized<'a> {
    precomputed: Option<&'a NormalizedProc>,
    owned: Option<NormalizedProc>,
    needs_ci_paths: bool,
    needs_cmdline: bool,
}

impl<'a> LazyNormalized<'a> {
    fn new(
        precomputed: Option<&'a NormalizedProc>,
        needs_ci_paths: bool,
        needs_cmdline: bool,
    ) -> Self {
        Self {
            precomputed,
            owned: None,
            needs_ci_paths,
            needs_cmdline,
        }
    }

    fn get(&mut self, p: &Proc) -> &NormalizedProc {
        self.precomputed.unwrap_or_else(|| {
            self.owned.get_or_insert_with(|| {
                NormalizedProc::new(p, self.needs_ci_paths, self.needs_cmdline)
            })
        })
    }
}

/// Pre-compiled block rules indexed for O(1) lookup while preserving
/// first-match precedence from [`AppRules::block`].
#[derive(Default)]
struct CompiledBlockRules {
    /// Lowercased name (without `.exe`) -> earliest rule index.
    names: HashMap<String, usize>,
    /// Lowercased `app_id` (without stripping `.exe`) -> earliest rule index.
    app_ids: HashMap<String, usize>,
    /// 15-byte UTF-8 prefix of lowercased rules longer than 15 bytes -> earliest rule index.
    truncated_comm: HashMap<String, usize>,
    /// Case-sensitive path rules -> earliest rule index.
    paths_exact: HashMap<String, usize>,
    /// Case-insensitive lowercased path rules -> earliest rule index.
    paths_ci: HashMap<String, usize>,
    /// Non-empty lowercased `cmd:` needles in rule order -> `(needle, rule index)`.
    cmd_needles: Vec<(String, usize)>,
}

impl CompiledBlockRules {
    fn compile(block: &[(String, String)]) -> Self {
        let mut compiled = Self::default();
        for (idx, (rule, _)) in block.iter().enumerate() {
            if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
                if !needle.is_empty() {
                    compiled.cmd_needles.push((needle.to_lowercase(), idx));
                }
                continue;
            }
            if is_path(rule) {
                if is_case_sensitive_path(rule) {
                    compiled.paths_exact.entry(rule.clone()).or_insert(idx);
                } else {
                    compiled.paths_ci.entry(rule.to_lowercase()).or_insert(idx);
                }
                continue;
            }
            let lower = rule.to_lowercase();
            let name = strip_exe(&lower);
            compiled.names.entry(name.to_string()).or_insert(idx);
            if lower.len() > 15 && lower.is_char_boundary(15) {
                compiled
                    .truncated_comm
                    .entry(lower[..15].to_string())
                    .or_insert(idx);
            }
            compiled.app_ids.entry(lower).or_insert(idx);
        }
        compiled
    }

    fn is_empty(&self) -> bool {
        self.names.is_empty()
            && self.app_ids.is_empty()
            && self.truncated_comm.is_empty()
            && self.paths_exact.is_empty()
            && self.paths_ci.is_empty()
            && self.cmd_needles.is_empty()
    }

    fn find_match(&self, p: &Proc, norm: &NormalizedProc) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut consider = |idx: Option<&usize>| {
            if let Some(&i) = idx {
                best = Some(best.map_or(i, |b| b.min(i)));
            }
        };

        if !self.names.is_empty() {
            consider(self.names.get(norm.comm_name()));
            consider(self.names.get(&norm.exe_name));
            consider(self.names.get(&norm.argv0_name));
        }
        if !self.truncated_comm.is_empty() && norm.comm_lower.len() == 15 {
            consider(self.truncated_comm.get(&norm.comm_lower));
        }
        if !self.app_ids.is_empty()
            && let Some(id) = norm.app_id_lower.as_deref()
        {
            consider(self.app_ids.get(id));
        }
        if !self.paths_exact.is_empty() {
            consider(self.paths_exact.get(&p.exe));
            consider(self.paths_exact.get(&p.argv0));
        }
        if !self.paths_ci.is_empty() {
            if let Some(exe) = norm.exe_lower.as_deref() {
                consider(self.paths_ci.get(exe));
            }
            if let Some(argv0) = norm.argv0_lower.as_deref() {
                consider(self.paths_ci.get(argv0));
            }
        }
        if !self.cmd_needles.is_empty()
            && let Some(cmdline) = norm.cmdline_lower.as_deref()
        {
            for (needle, idx) in &self.cmd_needles {
                if best.is_some_and(|b| *idx >= b) {
                    break;
                }
                if cmdline.contains(needle.as_str()) {
                    best = Some(*idx);
                    break;
                }
            }
        }
        best
    }
}

/// Pre-compiled allow-only rules. Ignores self-modifiable `comm` and `argv0`
/// so another program can't borrow an allowed app's name. On Linux, requires
/// either a root-owned executable whose canonical `/proc/<pid>/exe` path
/// matches the rule, or a kernel-verified system Flatpak / Snap sandbox ID.
#[derive(Default)]
struct CompiledAllowRules {
    #[cfg(not(target_os = "linux"))]
    names: HashSet<String>,
    #[cfg(not(target_os = "linux"))]
    app_ids: HashSet<String>,
    paths_exact: HashSet<String>,
    #[cfg(target_os = "linux")]
    sandbox_ids: HashSet<String>,
    #[cfg(not(target_os = "linux"))]
    paths_ci: HashSet<String>,
    #[cfg(not(target_os = "linux"))]
    cmd_needles: Vec<String>,
}

impl CompiledAllowRules {
    #[cfg(target_os = "linux")]
    fn compile(rules: &[String]) -> Self {
        let mut compiled = Self::default();
        for rule in rules {
            match parse_linux_allow_rule(rule) {
                Some(LinuxAllowRule::Path(path)) => {
                    compiled.paths_exact.insert(path.to_string());
                }
                Some(LinuxAllowRule::Flatpak(_) | LinuxAllowRule::Snap { .. }) => {
                    compiled.sandbox_ids.insert(rule.clone());
                }
                None => {}
            }
        }
        compiled
    }

    #[cfg(not(target_os = "linux"))]
    fn compile(rules: &[String]) -> Self {
        let mut compiled = Self::default();
        for rule in rules {
            if let Some(needle) = rule.strip_prefix(CMD_PREFIX) {
                if !needle.is_empty() {
                    compiled.cmd_needles.push(needle.to_lowercase());
                }
                continue;
            }
            if is_path(rule) {
                if is_case_sensitive_path(rule) {
                    compiled.paths_exact.insert(rule.clone());
                } else {
                    compiled.paths_ci.insert(rule.to_lowercase());
                }
                continue;
            }
            let lower = rule.to_lowercase();
            compiled.names.insert(strip_exe(&lower).to_string());
            compiled.app_ids.insert(lower);
        }
        compiled
    }

    #[cfg(target_os = "linux")]
    fn matches(&self, p: &Proc, _norm: &NormalizedProc) -> bool {
        (p.system_exe && !self.paths_exact.is_empty() && self.paths_exact.contains(&p.exe))
            || (!self.sandbox_ids.is_empty()
                && p.verified_sandbox_id
                    .as_deref()
                    .is_some_and(|id| self.sandbox_ids.contains(id)))
    }

    #[cfg(not(target_os = "linux"))]
    fn matches(&self, p: &Proc, norm: &NormalizedProc) -> bool {
        if !self.names.is_empty() && self.names.contains(&norm.exe_name) {
            return true;
        }
        if !self.app_ids.is_empty()
            && norm
                .app_id_lower
                .as_deref()
                .is_some_and(|id| self.app_ids.contains(id))
        {
            return true;
        }
        if !self.paths_exact.is_empty() && self.paths_exact.contains(&p.exe) {
            return true;
        }
        if !self.paths_ci.is_empty()
            && norm
                .exe_lower
                .as_deref()
                .is_some_and(|exe| self.paths_ci.contains(exe))
        {
            return true;
        }
        !self.cmd_needles.is_empty()
            && norm
                .cmdline_lower
                .as_deref()
                .is_some_and(|cmd| self.cmd_needles.iter().any(|n| cmd.contains(n.as_str())))
    }

    fn needs_ci_paths(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            false
        }
        #[cfg(not(target_os = "linux"))]
        {
            !self.paths_ci.is_empty()
        }
    }

    fn needs_cmdline(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            false
        }
        #[cfg(not(target_os = "linux"))]
        {
            !self.cmd_needles.is_empty()
        }
    }
}

struct CompiledAppRules {
    block: CompiledBlockRules,
    allow_only: Vec<CompiledAllowRules>,
    needs_ci_paths: bool,
    needs_cmdline: bool,
}

impl CompiledAppRules {
    fn compile(rules: &AppRules) -> Self {
        let block = CompiledBlockRules::compile(&rules.block);
        let allow_only: Vec<CompiledAllowRules> = rules
            .allow_only
            .iter()
            .map(|(r, _)| CompiledAllowRules::compile(r))
            .collect();
        let needs_ci_paths =
            !block.paths_ci.is_empty() || allow_only.iter().any(CompiledAllowRules::needs_ci_paths);
        let needs_cmdline = !block.cmd_needles.is_empty()
            || allow_only.iter().any(CompiledAllowRules::needs_cmdline);
        Self {
            block,
            allow_only,
            needs_ci_paths,
            needs_cmdline,
        }
    }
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

/// App rules for usage-limited blocks observed without terminating processes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeterAppRules {
    /// `(block_id, app_rules)` for blocks in `AppMode::Block` (plus filter-list apps).
    pub block: Vec<(String, Vec<String>)>,
    /// `(block_id, allowed_rules)` for blocks in `AppMode::Allow`.
    pub allow_only: Vec<(String, Vec<String>)>,
}

impl MeterAppRules {
    pub fn is_empty(&self) -> bool {
        self.block.is_empty() && self.allow_only.is_empty()
    }
}

struct CompiledMeterAppRules {
    block: Vec<(String, CompiledBlockRules)>,
    allow_only: Vec<(String, CompiledAllowRules)>,
    needs_ci_paths: bool,
    needs_cmdline: bool,
}

impl CompiledMeterAppRules {
    fn compile(rules: &MeterAppRules) -> Self {
        let block: Vec<(String, CompiledBlockRules)> = rules
            .block
            .iter()
            .map(|(id, app_rules)| {
                let pairs: Vec<(String, String)> =
                    app_rules.iter().map(|r| (r.clone(), id.clone())).collect();
                (id.clone(), CompiledBlockRules::compile(&pairs))
            })
            .collect();
        let allow_only: Vec<(String, CompiledAllowRules)> = rules
            .allow_only
            .iter()
            .map(|(id, app_rules)| (id.clone(), CompiledAllowRules::compile(app_rules)))
            .collect();
        let needs_ci_paths = block.iter().any(|(_, c)| !c.paths_ci.is_empty())
            || allow_only.iter().any(|(_, c)| c.needs_ci_paths());
        let needs_cmdline = block.iter().any(|(_, c)| !c.cmd_needles.is_empty())
            || allow_only.iter().any(|(_, c)| c.needs_cmdline());
        Self {
            block,
            allow_only,
            needs_ci_paths,
            needs_cmdline,
        }
    }
}

#[cfg(target_os = "linux")]
fn is_sandbox_unit(unit: &str) -> bool {
    unit.starts_with("app-flatpak-") || (unit.starts_with("snap.") && unit.ends_with(".scope"))
}

/// Which apps an allow-only block lets run: those a rule matches, with every
/// process of their app unit and everything they started. Only processes
/// that are part of an app pass allowance on to their children, so the
/// desktop that started an app doesn't make all its apps allowed.
///
/// On Linux, Flatpak and Snap scopes do not receive blanket unit-wide
/// allowance; each process in a sandbox scope must either pass sandbox
/// verification itself or descend from a verified process within the same
/// mount namespace.
struct Allowed<'a> {
    units: HashSet<&'a str>,
    #[cfg(target_os = "linux")]
    verified_pids: HashSet<u32>,
    memo: HashMap<u32, bool>,
}

impl<'a> Allowed<'a> {
    fn new(
        rules: &CompiledAllowRules,
        procs: &'a [Proc],
        normalized: &[Option<NormalizedProc>],
    ) -> Self {
        let mut units = HashSet::new();
        #[cfg(target_os = "linux")]
        let mut verified_pids = HashSet::new();
        for (p, norm) in procs.iter().zip(normalized) {
            let Some(unit) = p.app_unit.as_deref() else {
                continue;
            };
            let Some(norm) = norm.as_ref() else { continue };
            if !rules.matches(p, norm) {
                continue;
            }
            #[cfg(target_os = "linux")]
            if is_sandbox_unit(unit) {
                verified_pids.insert(p.pid);
                continue;
            }
            units.insert(unit);
        }
        Self {
            units,
            #[cfg(target_os = "linux")]
            verified_pids,
            memo: HashMap::new(),
        }
    }

    fn allows(&mut self, p: &Proc, by_pid: &HashMap<u32, &Proc>) -> bool {
        let mut chain = vec![];
        let mut pid = p.pid;
        let mut decided = None;
        // Bounded, in case parent ids form a loop (pids get reused).
        for _ in 0..64 {
            if let Some(&known) = self.memo.get(&pid) {
                decided = Some(known);
                break;
            }
            let Some(q) = by_pid.get(&pid).copied() else {
                decided = Some(false);
                break;
            };
            chain.push(pid);
            match self.check(q, by_pid) {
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
    fn check(&self, q: &Proc, by_pid: &HashMap<u32, &Proc>) -> ControlFlow<bool> {
        let Some(unit) = q.app_unit.as_deref() else {
            return ControlFlow::Break(false);
        };
        #[cfg(target_os = "linux")]
        if self.verified_pids.contains(&q.pid) {
            return ControlFlow::Break(true);
        }
        if self.units.contains(unit) {
            return ControlFlow::Break(true);
        }
        if q.ppid <= 1 || q.ppid == q.pid {
            return ControlFlow::Break(false);
        }
        #[cfg(target_os = "linux")]
        {
            let Some(parent) = by_pid.get(&q.ppid).copied() else {
                return ControlFlow::Break(false);
            };
            let parent_in_sandbox = parent.app_unit.as_deref().is_some_and(is_sandbox_unit);
            if (is_sandbox_unit(unit) || parent_in_sandbox)
                && (q.mnt_ns.is_none() || q.mnt_ns != parent.mnt_ns)
            {
                return ControlFlow::Break(false);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = by_pid;
        ControlFlow::Continue(())
    }
}

/// Closes matching processes: politely first, forcefully if they linger.
pub struct Killer {
    table: Box<dyn ProcessTable>,
    own_pid: u32,
    pending: HashMap<u32, (Instant, u64)>,
    last_report: HashMap<String, Instant>,
    cached_rules: Option<(AppRules, CompiledAppRules)>,
    cached_meter: Option<(MeterAppRules, CompiledMeterAppRules)>,
    cached_fg_app: Option<(u32, String)>,
}

impl Killer {
    pub fn new(table: Box<dyn ProcessTable>) -> Self {
        Self {
            table,
            own_pid: std::process::id(),
            pending: HashMap::new(),
            last_report: HashMap::new(),
            cached_rules: None,
            cached_meter: None,
            cached_fg_app: None,
        }
    }

    /// Resolve a normalized app/process name for `pid`, caching the most recent
    /// foreground PID so repeated Coach polls avoid unnecessary process scans.
    pub fn resolve_app_id(&mut self, pid: u32) -> Option<String> {
        if let Some((cached_pid, app)) = &self.cached_fg_app
            && *cached_pid == pid
        {
            return Some(app.clone());
        }
        let all = self.table.list();
        let found = all.into_iter().find(|p| p.pid == pid).and_then(|p| {
            let name = if !p.comm.is_empty() {
                p.comm
            } else if !p.exe.is_empty() {
                p.exe
            } else {
                p.app_id.unwrap_or_default()
            };
            deepwork_core::coach::normalize_app_id(&name)
        });
        self.cached_fg_app = found.as_ref().map(|app| (pid, app.clone()));
        found
    }

    pub fn process_table(&self) -> &dyn ProcessTable {
        self.table.as_ref()
    }

    /// Returns newly blocked `(app, block)` pairs worth reporting.
    #[cfg(test)]
    pub fn enforce(&mut self, rules: &AppRules) -> Vec<(String, String)> {
        self.enforce_and_meter(rules, &MeterAppRules::default(), None)
            .0
    }

    fn sync_rule_caches(&mut self, rules: &AppRules, meter: &MeterAppRules) -> bool {
        if rules.is_empty() {
            self.pending.clear();
            self.cached_rules = None;
        }
        if meter.is_empty() {
            self.cached_meter = None;
        }
        if rules.is_empty() && meter.is_empty() {
            return false;
        }
        if !rules.is_empty() && !matches!(&self.cached_rules, Some((cached, _)) if cached == rules)
        {
            self.cached_rules = Some((rules.clone(), CompiledAppRules::compile(rules)));
        }
        if !meter.is_empty() && !matches!(&self.cached_meter, Some((cached, _)) if cached == meter)
        {
            self.cached_meter = Some((meter.clone(), CompiledMeterAppRules::compile(meter)));
        }
        true
    }

    /// Polls the process table once to terminate apps matching `rules` and
    /// report which usage-limited blocks in `meter` have running target apps
    /// (without terminating metered processes).
    ///
    /// When `foreground_pids` is `Some`, only processes whose PID is in
    /// `foreground_pids` or whose `app_unit` matches a foreground process's
    /// `app_unit` are metered. Process blocking (`rules`) always applies to all
    /// non-exempt processes regardless of foreground state.
    pub fn enforce_and_meter(
        &mut self,
        rules: &AppRules,
        meter: &MeterAppRules,
        foreground_pids: Option<&HashSet<u32>>,
    ) -> (Vec<(String, String)>, HashSet<String>) {
        if !self.sync_rule_caches(rules, meter) {
            return (vec![], HashSet::new());
        }
        let compiled = self.cached_rules.as_ref().map(|(_, c)| c);
        let compiled_meter = self.cached_meter.as_ref().map(|(_, c)| c);

        let all = self.table.list();
        let mut ctx = build_scan_context(&all, rules, compiled, compiled_meter);
        let fg_app_units: HashSet<&str> = match foreground_pids {
            Some(fg) if !fg.is_empty() => all
                .iter()
                .filter(|p| fg.contains(&p.pid))
                .filter_map(|p| p.app_unit.as_deref())
                .collect(),
            _ => HashSet::new(),
        };
        let mut metered_active = HashSet::new();
        let mut batch = TerminationBatch::default();

        for (idx, p) in all.iter().enumerate() {
            if is_exempt_process(p, self.own_pid) {
                continue;
            }
            let mut norm = LazyNormalized::new(
                ctx.normalized.get(idx).and_then(Option::as_ref),
                ctx.needs_ci_paths,
                ctx.needs_cmdline,
            );
            let foreground_eligible = match foreground_pids {
                None => true,
                Some(fg) => {
                    fg.contains(&p.pid)
                        || p.app_unit
                            .as_deref()
                            .is_some_and(|u| fg_app_units.contains(u))
                }
            };
            if foreground_eligible && let Some(cm) = compiled_meter {
                record_meter_matches(
                    p,
                    &mut norm,
                    cm,
                    &mut ctx.meter_allowed,
                    &ctx.by_pid,
                    &mut metered_active,
                );
            }
            let Some(compiled) = compiled else { continue };
            let Some(matched) =
                match_blocked_process(p, &mut norm, rules, compiled, &mut ctx.allowed, &ctx.by_pid)
            else {
                continue;
            };
            schedule_termination(
                &mut self.pending,
                &mut self.last_report,
                self.table.as_ref(),
                p,
                matched,
                &mut batch,
            );
        }
        for (processes, force) in [(batch.quit, false), (batch.kill, true)] {
            if !processes.is_empty() {
                self.table.terminate(&processes, force);
            }
        }
        self.pending.retain(|pid, _| batch.seen.contains(pid));
        (batch.report, metered_active)
    }
}

struct ScanContext<'a> {
    needs_ci_paths: bool,
    needs_cmdline: bool,
    by_pid: HashMap<u32, &'a Proc>,
    normalized: Vec<Option<NormalizedProc>>,
    allowed: Vec<(Allowed<'a>, &'a str)>,
    meter_allowed: Vec<(Allowed<'a>, &'a str)>,
}

struct BlockedMatch<'a> {
    key: String,
    name: String,
    block: &'a str,
}

#[derive(Default)]
struct TerminationBatch {
    seen: HashSet<u32>,
    report: Vec<(String, String)>,
    quit: Vec<Proc>,
    kill: Vec<Proc>,
}

fn build_scan_context<'a>(
    all: &'a [Proc],
    rules: &'a AppRules,
    compiled: Option<&CompiledAppRules>,
    compiled_meter: Option<&'a CompiledMeterAppRules>,
) -> ScanContext<'a> {
    let any_allow_only = compiled.is_some_and(|c| !c.allow_only.is_empty())
        || compiled_meter.is_some_and(|c| !c.allow_only.is_empty());
    let needs_ci_paths = compiled.is_some_and(|c| c.needs_ci_paths)
        || compiled_meter.is_some_and(|c| c.needs_ci_paths);
    let needs_cmdline = compiled.is_some_and(|c| c.needs_cmdline)
        || compiled_meter.is_some_and(|c| c.needs_cmdline);

    let by_pid: HashMap<u32, &Proc> = if !any_allow_only {
        HashMap::new()
    } else {
        all.iter().map(|p| (p.pid, p)).collect()
    };
    let normalized: Vec<Option<NormalizedProc>> = if !any_allow_only {
        Vec::new()
    } else {
        all.iter()
            .map(|p| {
                p.app_unit
                    .is_some()
                    .then(|| NormalizedProc::new(p, needs_ci_paths, needs_cmdline))
            })
            .collect()
    };

    let allowed: Vec<(Allowed<'a>, &'a str)> = compiled
        .map(|c| {
            c.allow_only
                .iter()
                .zip(&rules.allow_only)
                .map(|(compiled_allow, (_, block))| {
                    (
                        Allowed::new(compiled_allow, all, &normalized),
                        block.as_str(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let meter_allowed: Vec<(Allowed<'a>, &'a str)> = compiled_meter
        .map(|c| {
            c.allow_only
                .iter()
                .map(|(id, compiled_allow)| {
                    (Allowed::new(compiled_allow, all, &normalized), id.as_str())
                })
                .collect()
        })
        .unwrap_or_default();

    ScanContext {
        needs_ci_paths,
        needs_cmdline,
        by_pid,
        normalized,
        allowed,
        meter_allowed,
    }
}

fn is_exempt_process(p: &Proc, own_pid: u32) -> bool {
    if p.pid <= 1 || p.pid == own_pid || p.privileged {
        return true;
    }
    // Elsewhere users choose the app id themselves.
    let package = if cfg!(windows) {
        p.app_id.as_deref()
    } else {
        None
    };
    p.system_exe
        && (is_protected_process(basename(&p.exe)) || package.is_some_and(is_protected_process))
}

fn record_meter_matches(
    p: &Proc,
    norm: &mut LazyNormalized<'_>,
    compiled_meter: &CompiledMeterAppRules,
    meter_allowed: &mut [(Allowed<'_>, &str)],
    by_pid: &HashMap<u32, &Proc>,
    metered_active: &mut HashSet<String>,
) {
    for (id, block_rules) in &compiled_meter.block {
        if metered_active.contains(id) || block_rules.is_empty() {
            continue;
        }
        if block_rules.find_match(p, norm.get(p)).is_some() {
            metered_active.insert(id.clone());
        }
    }
    if p.app_unit.is_some() {
        for (a, id) in meter_allowed {
            if metered_active.contains(*id) {
                continue;
            }
            if !a.allows(p, by_pid) {
                metered_active.insert((*id).to_string());
            }
        }
    }
}

fn match_blocked_process<'a>(
    p: &Proc,
    norm: &mut LazyNormalized<'_>,
    rules: &'a AppRules,
    compiled: &CompiledAppRules,
    allowed: &mut [(Allowed<'_>, &'a str)],
    by_pid: &HashMap<u32, &Proc>,
) -> Option<BlockedMatch<'a>> {
    if !compiled.block.is_empty()
        && let Some(rule_idx) = compiled.block.find_match(p, norm.get(p))
    {
        let (rule, block) = &rules.block[rule_idx];
        return Some(BlockedMatch {
            key: rule.to_lowercase(),
            name: display_name(rule, p),
            block: block.as_str(),
        });
    }
    p.app_unit.as_ref()?;
    let block = allowed
        .iter_mut()
        .find_map(|(a, block)| (!a.allows(p, by_pid)).then_some(*block))?;
    let name = app_name(p);
    Some(BlockedMatch {
        key: format!("app:{}", name.to_lowercase()),
        name,
        block,
    })
}

fn schedule_termination(
    pending: &mut HashMap<u32, (Instant, u64)>,
    last_report: &mut HashMap<String, Instant>,
    table: &dyn ProcessTable,
    p: &Proc,
    matched: BlockedMatch<'_>,
    batch: &mut TerminationBatch,
) {
    batch.seen.insert(p.pid);
    match pending.get(&p.pid) {
        Some((at, st)) if *st == p.start_time => {
            if at.elapsed() > table.grace() {
                batch.kill.push(p.clone());
            }
        }
        _ => {
            pending.insert(p.pid, (Instant::now(), p.start_time));
            let recent = last_report
                .get(&matched.key)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(10));
            if !recent {
                last_report.insert(matched.key, Instant::now());
                batch.report.push((matched.name, matched.block.to_string()));
            }
            batch.quit.push(p.clone());
        }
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
