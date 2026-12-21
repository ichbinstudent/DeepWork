//! Linux: the reference platform, with every feature.
//!
//! - websites: `/etc/hosts` + systemd-resolved cache flush
//! - browsers: JSON policy files for Chromium-based browsers and Firefox
//! - apps: `/proc`, with app ids from systemd scopes
//! - network: nftables + a transparent SNI/Host filter
//! - freeze: `loginctl lock-sessions`
//! - hardcore: sudoers, doas, polkit and root's password

mod cmd;
mod hardcore;
mod net;
mod netfilter;
mod procs;
mod proxy;
mod x11;

use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Options, Paths, Platform, System, UserActivity, spawn_quiet};
use crate::browser::{ChromiumFlavor, Layout};

/// Upper bound on any single `ss -tnHe` socket scan.
const SS_TIMEOUT: Duration = Duration::from_secs(5);
/// Minimum interval between `loginctl` user-activity polls.
const LOGIND_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Upper bound on any single `loginctl` user-activity query.
const LOGIND_TIMEOUT: Duration = Duration::from_secs(2);

pub fn paths() -> Paths {
    Paths {
        state_dir: "/var/lib/deepwork".into(),
        config: "/etc/deepwork/config.json".into(),
    }
}

pub fn platform(opts: &Options) -> Platform {
    let run = !opts.sandbox;
    let net = if (opts.force_net || (run && super::is_privileged())) && netfilter::available() {
        Some(Box::new(net::LinuxNet::new(opts)) as Box<dyn super::NetGuard>)
    } else {
        if run {
            eprintln!(
                "deepwork: nft not available or not root; encrypted DNS blocking and HTTPS \
                 filtering are off"
            );
        }
        None
    };
    Platform {
        os: "Linux",
        system: Box::new(LinuxSystem::new(
            opts.root.join("etc/hosts"),
            run,
            opts.filter_uid_min,
        )),
        browsers: Some(Layout {
            chromium: CHROMIUM_FLAVORS,
            chromium_store: None,
            firefox: Some((FIREFOX_POLICY, FIREFOX_MARKERS)),
        }),
        processes: Some(Box::new(procs::ProcFs::new(
            opts.filter_uid_min,
            opts.root.join("etc/xdg/autostart"),
        ))),
        windows: Some(Box::new(x11::X11WindowGuard::new(opts.filter_uid_min))),
        net,
        admin: Some(Box::new(hardcore::Hardcore::new(
            hardcore::Paths::new(&opts.root, &opts.state_dir),
            run,
        ))),
    }
}

trait SocketCutter: Send + 'static {
    fn list_established(&self) -> Result<String, String>;
    fn kill_chunk(&self, filter: &str);
}

struct SystemSocketCutter;

impl SocketCutter for SystemSocketCutter {
    fn list_established(&self) -> Result<String, String> {
        let out = cmd::run_with_timeout(
            "ss",
            &["-tnHe", "state", "established", WEB_PORTS],
            None,
            true,
            false,
            SS_TIMEOUT,
        )?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!("ss failed ({})", out.status))
        }
    }

    fn kill_chunk(&self, filter: &str) {
        spawn_quiet("ss", &["-K", "-tn", "state", "established", filter]);
    }
}

struct CutState {
    pending: Option<HashSet<IpAddr>>,
    busy: bool,
    shutdown: bool,
}

struct CutWorker {
    shared: Arc<(Mutex<CutState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    live_workers: Arc<std::sync::atomic::AtomicUsize>,
}

impl CutWorker {
    fn new(uid_min: u32, cutter: Box<dyn SocketCutter>) -> Self {
        let shared = Arc::new((
            Mutex::new(CutState {
                pending: None,
                busy: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        #[cfg(test)]
        let live_workers = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        #[cfg(test)]
        let worker_live = Arc::clone(&live_workers);
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::spawn(move || {
            #[cfg(test)]
            struct LiveGuard(Arc<std::sync::atomic::AtomicUsize>);
            #[cfg(test)]
            impl Drop for LiveGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            #[cfg(test)]
            let _guard = LiveGuard(worker_live);
            cut_worker_loop(worker_shared, uid_min, cutter);
        });
        Self {
            shared,
            worker: Some(worker),
            #[cfg(test)]
            live_workers,
        }
    }

    fn enqueue(&self, ips: &[IpAddr]) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        state
            .pending
            .get_or_insert_default()
            .extend(ips.iter().map(IpAddr::to_canonical));
        drop(state);
        self.shared.1.notify_all();
    }

    #[cfg(test)]
    fn wait_idle(&self) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while (state.pending.is_some() || state.busy) && !state.shutdown {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for CutWorker {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        state.shutdown = true;
        state.pending = None;
        drop(state);
        self.shared.1.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn cut_worker_loop(
    shared: Arc<(Mutex<CutState>, Condvar)>,
    uid_min: u32,
    cutter: Box<dyn SocketCutter>,
) {
    let (lock, cvar) = &*shared;
    loop {
        let ips = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(ips) = state.pending.take() {
                    state.busy = true;
                    break ips;
                }
                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        match cutter.list_established() {
            Ok(listing) => {
                for chunk in web_connections(&listing, &ips, uid_min).chunks(16) {
                    let filter = chunk
                        .iter()
                        .map(|(local, peer)| format!("( src {local} dst {peer} )"))
                        .collect::<Vec<_>>()
                        .join(" or ");
                    cutter.kill_chunk(&filter);
                }
            }
            Err(e) => {
                eprintln!("deepwork: connection cut scan failed: {e}");
            }
        }

        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.busy = false;
        cvar.notify_all();
    }
}

#[derive(Default)]
struct ActivityCache {
    last_poll: Option<Instant>,
    last_activity: Option<UserActivity>,
}

struct LinuxSystem {
    hosts: PathBuf,
    /// Run system commands (off in the sandbox).
    run: bool,
    loginctl_ok: bool,
    cut_worker: Option<CutWorker>,
    activity_cache: Mutex<ActivityCache>,
}

impl LinuxSystem {
    fn new(hosts: PathBuf, run: bool, uid_min: u32) -> Self {
        let loginctl_ok = run && loginctl_available();
        let cut_worker = run.then(|| CutWorker::new(uid_min, Box::new(SystemSocketCutter)));
        Self {
            hosts,
            run,
            loginctl_ok,
            cut_worker,
            activity_cache: Mutex::new(ActivityCache::default()),
        }
    }

    #[cfg(test)]
    fn with_cutter(hosts: PathBuf, uid_min: u32, cutter: Box<dyn SocketCutter>) -> Self {
        Self {
            hosts,
            run: true,
            loginctl_ok: false,
            cut_worker: Some(CutWorker::new(uid_min, cutter)),
            activity_cache: Mutex::new(ActivityCache::default()),
        }
    }
}

/// `ss` filter for connections to websites.
const WEB_PORTS: &str = "( dport = :443 or dport = :80 )";

/// The connections in `ss -tnHe state established` output that may be cut:
/// to a website (port 443 or 80) at one of `ips`, made by a person's
/// account. Root's and services' connections, and connections coming in
/// (SSH, say), stay up whatever address a website is given. Returns each
/// one's local and remote address the way `ss` writes them.
fn web_connections(listing: &str, ips: &HashSet<IpAddr>, uid_min: u32) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (local, peer) = (*fields.get(2)?, *fields.get(3)?);
            let remote: SocketAddr = peer.parse().ok()?;
            // ss leaves the uid out for root's connections.
            let uid = fields.iter().find_map(|f| f.strip_prefix("uid:"))?;
            let person = procs::is_user_account(uid.parse().ok()?, uid_min);
            (person
                && matches!(remote.port(), 443 | 80)
                && ips.contains(&remote.ip().to_canonical()))
            .then(|| (local.to_string(), peer.to_string()))
        })
        .collect()
}

impl System for LinuxSystem {
    fn hosts_file(&self) -> Option<PathBuf> {
        Some(self.hosts.clone())
    }

    fn flush_dns(&self) {
        if self.run {
            spawn_quiet("resolvectl", &["flush-caches"]);
        }
    }

    fn cut_connections(&self, ips: &[IpAddr]) {
        if ips.is_empty() {
            return;
        }
        if let Some(worker) = &self.cut_worker {
            worker.enqueue(ips);
        }
    }

    fn can_lock_screen(&self) -> bool {
        !self.run || self.loginctl_ok
    }

    fn lock_screen(&self) -> Result<(), String> {
        if !self.run {
            return Ok(());
        }
        run_loginctl(&["lock-sessions"])?;
        let listing = run_loginctl(&["list-sessions", "--no-legend", "--no-pager"])?;
        let mut sessions = Vec::new();
        for id in parse_session_ids(&listing) {
            let out = run_loginctl(&[
                "show-session",
                id,
                "-p",
                "Type",
                "-p",
                "State",
                "-p",
                "LockedHint",
                "--no-pager",
            ])?;
            sessions.push((id.to_string(), SessionInfo::parse(&out)));
        }
        verify_sessions_locked(&sessions)
    }

    fn boot_id(&self) -> Option<String> {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn supports_idle_detection(&self) -> bool {
        self.loginctl_ok
    }

    fn user_activity(&self) -> Option<UserActivity> {
        if !self.loginctl_ok {
            return None;
        }
        let now = Instant::now();
        {
            let cache = self
                .activity_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if cache
                .last_poll
                .is_some_and(|t| now.saturating_duration_since(t) < LOGIND_POLL_INTERVAL)
            {
                return cache.last_activity;
            }
        }
        let activity = query_logind_activity();
        let mut cache = self
            .activity_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.last_poll = Some(Instant::now());
        cache.last_activity = activity;
        activity
    }
}

fn query_logind_activity() -> Option<UserActivity> {
    let listing = run_loginctl_timeout(&["list-sessions", "--no-legend", "--no-pager"]).ok()?;
    let mut sessions = Vec::new();
    for id in parse_session_ids(&listing) {
        if let Ok(out) = run_loginctl_timeout(&[
            "show-session",
            id,
            "-p",
            "Type",
            "-p",
            "State",
            "-p",
            "LockedHint",
            "-p",
            "IdleHint",
            "-p",
            "IdleSinceHintMonotonic",
            "--no-pager",
        ]) {
            sessions.push(SessionInfo::parse(&out));
        }
    }
    summarize_sessions_activity(&sessions, monotonic_micros())
}

fn run_loginctl_timeout(args: &[&str]) -> Result<String, String> {
    let out = cmd::run_with_timeout("loginctl", args, None, true, false, LOGIND_TIMEOUT)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("loginctl failed ({})", out.status))
    }
}

fn monotonic_micros() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid timespec; CLOCK_MONOTONIC always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec.max(0) as u64)
        .saturating_mul(1_000_000)
        .saturating_add((ts.tv_nsec.max(0) as u64) / 1_000)
}

fn loginctl_available() -> bool {
    Command::new("loginctl")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run_loginctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("loginctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run loginctl: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let subcmd = args.first().copied().unwrap_or("");
        Err(if detail.is_empty() {
            format!("loginctl {subcmd} failed with {}", out.status)
        } else {
            format!("loginctl {subcmd} failed: {detail}")
        })
    }
}

fn parse_session_ids(listing: &str) -> Vec<&str> {
    listing
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SessionInfo {
    session_type: String,
    state: String,
    locked_hint: bool,
    idle_hint: bool,
    idle_since_hint_monotonic: u64,
}

impl SessionInfo {
    fn parse(output: &str) -> Self {
        let mut info = Self::default();
        for line in output.lines() {
            if let Some((key, value)) = line.split_once('=') {
                match key.trim() {
                    "Type" => info.session_type = value.trim().to_string(),
                    "State" => info.state = value.trim().to_string(),
                    "LockedHint" => info.locked_hint = value.trim() == "yes",
                    "IdleHint" => info.idle_hint = value.trim() == "yes",
                    "IdleSinceHintMonotonic" => {
                        info.idle_since_hint_monotonic = value.trim().parse().unwrap_or(0);
                    }
                    _ => {}
                }
            }
        }
        info
    }

    fn is_graphical(&self) -> bool {
        matches!(self.session_type.as_str(), "x11" | "wayland" | "mir")
    }

    fn is_active_graphical(&self) -> bool {
        self.state == "active" && self.is_graphical()
    }
}

/// Summarize `systemd-logind` session properties into a single [`UserActivity`]
/// snapshot across X11 and Wayland sessions.
fn summarize_sessions_activity(
    sessions: &[SessionInfo],
    now_mono_usec: u64,
) -> Option<UserActivity> {
    let mut saw_graphical = false;
    let mut saw_active_graphical = false;
    let mut min_idle: Option<Duration> = None;

    for info in sessions {
        if !info.is_graphical() {
            continue;
        }
        saw_graphical = true;
        if !info.is_active_graphical() {
            continue;
        }
        saw_active_graphical = true;
        if info.locked_hint {
            continue;
        }
        let idle = if info.idle_hint && info.idle_since_hint_monotonic > 0 {
            Duration::from_micros(now_mono_usec.saturating_sub(info.idle_since_hint_monotonic))
        } else {
            Duration::ZERO
        };
        min_idle = Some(match min_idle {
            Some(prev) => prev.min(idle),
            None => idle,
        });
    }

    if !saw_graphical {
        return None;
    }
    if !saw_active_graphical {
        return Some(UserActivity {
            locked: true,
            idle_for: None,
        });
    }
    match min_idle {
        Some(idle) => Some(UserActivity {
            locked: false,
            idle_for: Some(idle),
        }),
        None => Some(UserActivity {
            locked: true,
            idle_for: None,
        }),
    }
}

fn verify_sessions_locked(sessions: &[(String, SessionInfo)]) -> Result<(), String> {
    let unlocked: Vec<&str> = sessions
        .iter()
        .filter(|(_, info)| info.is_active_graphical() && !info.locked_hint)
        .map(|(id, _)| id.as_str())
        .collect();
    if unlocked.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "active graphical session(s) did not report LockedHint=yes: {}",
            unlocked.join(", ")
        ))
    }
}

/// Policy directories and the files whose presence means the browser is installed.
const CHROMIUM_FLAVORS: &[ChromiumFlavor] = &[
    ChromiumFlavor {
        name: "Chrome",
        dir: "/etc/opt/chrome/policies/managed",
        markers: &[
            "/opt/google/chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/google-chrome",
        ],
    },
    ChromiumFlavor {
        name: "Chromium",
        dir: "/etc/chromium/policies/managed",
        markers: &[
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/lib/chromium",
        ],
    },
    ChromiumFlavor {
        name: "Brave",
        dir: "/etc/brave/policies/managed",
        markers: &[
            "/opt/brave.com",
            "/opt/brave-bin",
            "/usr/bin/brave",
            "/usr/bin/brave-browser",
        ],
    },
    ChromiumFlavor {
        name: "Edge",
        dir: "/etc/opt/edge/policies/managed",
        markers: &[
            "/opt/microsoft/msedge",
            "/usr/bin/microsoft-edge-stable",
            "/usr/bin/microsoft-edge",
        ],
    },
    ChromiumFlavor {
        name: "Vivaldi",
        dir: "/etc/opt/vivaldi/policies/managed",
        markers: &[
            "/opt/vivaldi",
            "/usr/bin/vivaldi-stable",
            "/usr/bin/vivaldi",
        ],
    },
];

const FIREFOX_POLICY: &str = "/etc/firefox/policies/policies.json";
const FIREFOX_MARKERS: &[&str] = &[
    "/usr/lib/firefox",
    "/usr/lib64/firefox",
    "/opt/firefox",
    "/usr/bin/firefox",
];

#[cfg(test)]
mod tests;
