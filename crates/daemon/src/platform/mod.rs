//! Everything that depends on the operating system.
//!
//! The rest of the daemon (rules, state, scheduling, the hosts file format,
//! browser policy contents, process matching, the request protocol) is
//! portable. Each OS module builds a [`Platform`] from the pieces it can
//! provide; a missing piece (`None`) means the feature isn't available there.
//! [`Platform::capabilities`] reports that to the app, which hides or
//! disables those features, and the service refuses them.
//!
//! To port DeepWork to a new OS, implement the traits below in a new module
//! and add it to [`native`]. Start with [`System`] and [`ProcessTable`];
//! the rest can stay `None` until it's ready.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use deepwork_core::protocol::{Capabilities, NetStatus};

use crate::browser::Layout;
use crate::procs::Proc;
use crate::webfilter::{BlockMeta, SiteBlockEvent, WebRules};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
pub mod session_guard;
#[cfg(unix)]
pub mod unix_ipc;
#[cfg(windows)]
pub mod windows;

/// How the daemon was started.
#[derive(Debug, Clone)]
pub struct Options {
    /// Prefix for every system file. `/` normally, a directory in the sandbox.
    pub root: PathBuf,
    pub state_dir: PathBuf,
    /// Keep all files under `root` and don't run system commands (testing).
    pub sandbox: bool,
    /// Leave the apps and windows alone that a block would close (testing).
    pub keep_apps: bool,
    /// Use the network protections even in the sandbox (test namespaces).
    pub force_net: bool,
    /// Lowest uid of a person's account (not on Windows). Only their processes are
    /// network-filtered or closed by app blocks; root and system accounts
    /// (services) never are.
    pub filter_uid_min: u32,
    /// Ports of the local HTTPS and HTTP filter.
    pub filter_ports: (u16, u16),
}

/// Default locations on this OS.
pub struct Paths {
    pub state_dir: PathBuf,
    pub config: PathBuf,
}

/// Snapshot of OS user activity for idle and screen-lock gating.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserActivity {
    /// Whether the active graphical session is currently locked.
    pub locked: bool,
    /// How long the user has been idle without input, if reported by the OS.
    pub idle_for: Option<Duration>,
}

impl UserActivity {
    /// Whether the user counts as active for focus statistics and usage
    /// metering under `idle_timeout_minutes` (`0` disables the idle timeout,
    /// while screen-lock still pauses accounting).
    pub fn is_active(&self, idle_timeout_minutes: u32) -> bool {
        if self.locked {
            return false;
        }
        if idle_timeout_minutes == 0 {
            return true;
        }
        let threshold = Duration::from_secs(u64::from(idle_timeout_minutes) * 60);
        self.idle_for.is_none_or(|d| d < threshold)
    }
}

/// Small, stateless OS services.
pub trait System: Send {
    /// The hosts file, if websites can be blocked through it.
    fn hosts_file(&self) -> Option<PathBuf>;
    /// Make the OS forget cached DNS answers after the hosts file changed.
    fn flush_dns(&self) {}
    /// Close open connections to websites (port 443 or 80) at these
    /// addresses, so browsers reconnect and hit the block. Only outgoing
    /// connections, and only people's own, never root's or a service's.
    /// HTTP/3 connections can't be closed, so those are refused for a while
    /// instead; no addresses means that a site was unblocked, and ends that.
    fn cut_connections(&self, _ips: &[IpAddr]) {}
    /// Whether [`System::lock_screen`] works (needed by Freeze).
    fn can_lock_screen(&self) -> bool {
        false
    }
    /// Lock every user session.
    fn lock_screen(&self) -> Result<(), String> {
        Ok(())
    }
    /// An id that changes with every boot (needed by the "Until restart" lock).
    fn boot_id(&self) -> Option<String> {
        None
    }
    /// Whether [`System::user_activity`] can detect OS idle and screen-lock state.
    fn supports_idle_detection(&self) -> bool {
        false
    }
    /// Current user activity snapshot (session lock and idle duration), or
    /// `None` if unavailable on this OS or session.
    fn user_activity(&self) -> Option<UserActivity> {
        None
    }
}

/// Listing and closing processes. Matching them against block rules is
/// portable (see [`crate::procs`]).
pub trait ProcessTable: Send {
    fn list(&self) -> Vec<Proc>;
    /// Whether [`ProcessTable::list`] fills in [`Proc::app_unit`] and
    /// [`Proc::ppid`], so blocks can close every app except some.
    fn knows_apps(&self) -> bool {
        false
    }
    /// How long a process gets between being asked and being killed.
    fn grace(&self) -> Duration {
        Duration::from_secs(3)
    }
    /// Ask processes (as [`ProcessTable::list`] gave them) to quit
    /// (`force = false`) or kill them (`force = true`).
    fn terminate(&self, processes: &[Proc], force: bool);
}

/// Which network protections a [`NetGuard`] wants or supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetWant {
    /// Refuse connections to well-known encrypted DNS servers.
    pub doh: bool,
    /// Check the site name of every web connection.
    pub filter: bool,
    /// Refuse traffic that would leave through a VPN tunnel.
    pub tunnels: bool,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // used by the Linux backend
impl NetWant {
    pub fn any(&self) -> bool {
        self.doh || self.filter || self.tunnels
    }

    /// Only what `supported` allows.
    pub fn and(self, supported: NetWant) -> NetWant {
        NetWant {
            doh: self.doh && supported.doh,
            filter: self.filter && supported.filter,
            tunnels: self.tunnels && supported.tunnels,
        }
    }
}

/// Per-tick blocked website counts attributed by optional block id, with
/// distinct `(domain, block_id)` entries capped and excess refusals aggregated
/// into `overflow` (and `overflow_by_block` for per-block / session totals).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BlockedWebsiteCounts {
    pub domains: BTreeMap<(String, Option<String>), u32>,
    pub overflow: u32,
    /// Excess refusals attributed to a specific block id (subset of `overflow`).
    pub overflow_by_block: BTreeMap<String, u32>,
}

impl BlockedWebsiteCounts {
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty() && self.overflow == 0 && self.overflow_by_block.is_empty()
    }
}

/// Firewall-level protections: encrypted DNS, the web filter and tunnels.
pub trait NetGuard: Send {
    fn supported(&self) -> NetWant;
    /// Called every tick; should be cheap when nothing changed.
    fn apply(&mut self, want: NetWant);
    /// Website rules (deny set and active allowlists with per-allowlist
    /// metadata) enforced by the web filter, along with active block metadata
    /// for denied domains.
    fn set_blocked(&mut self, rules: WebRules, meta: HashMap<String, BlockMeta>);
    /// Website rules for usage-limited blocks currently being metered
    /// (maps block id -> website rules to observe without blocking).
    fn set_metered(&mut self, _rules: HashMap<String, WebRules>) {}
    /// Return block ids that have active website traffic within the
    /// inactivity timeout.
    fn active_metered_blocks(&self) -> HashSet<String> {
        HashSet::new()
    }
    /// Drain throttled blocked-site refusal events recorded by the web filter.
    fn drain_site_blocks(&mut self) -> Vec<SiteBlockEvent> {
        Vec::new()
    }
    /// Refuse lookups of exactly these names, most important first. The
    /// hosts file only answers programs that ask the system for an address.
    /// Newer browsers also ask DNS for a site's HTTPS record, which can hold
    /// addresses too, and Firefox then goes there whatever the hosts file
    /// says (it only checks that file when it starts).
    fn hide_names(&mut self, _names: Vec<String>) {}
    fn status(&self) -> NetStatus;
    /// Return and reset per-`(domain, block_id)` website block counts since the last drain.
    fn drain_blocked_websites(&mut self) -> BlockedWebsiteCounts {
        BlockedWebsiteCounts::default()
    }
    /// Remove every rule (service stopping or uninstalling).
    fn cleanup(&mut self);
}

/// Taking administrator rights away while a hardcore block runs.
pub trait AdminLockout: Send {
    /// Keep rights away until `until`, or give them back when it is 0.
    fn apply(&mut self, until: f64);
    fn release(&mut self);
    /// Ways in that couldn't be closed.
    fn warnings(&self) -> Vec<String>;
}

/// A visible top-level window that was politely asked to close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowClose {
    pub title: String,
    pub rule: String,
    pub block: String,
}

/// Active foreground desktop window (owning PID and window title).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundWindow {
    pub pid: u32,
    pub title: String,
}

/// Enumerating visible top-level windows and politely asking matching ones
/// to close (never terminating the host process), plus foreground-window and
/// session-activity queries when supported by the desktop session.
pub trait WindowGuard: Send {
    /// Whether window-title inspection is currently available on this session.
    fn available(&self) -> bool {
        true
    }
    /// Inspect visible top-level windows and politely close those matching any
    /// `(pattern, block_name)` rule.
    fn close_matching(&mut self, rules: &[(String, String)]) -> Vec<WindowClose>;
    /// Whether [`WindowGuard::foreground_pids`] can inspect the active
    /// foreground window PID on this session.
    fn supports_foreground_pids(&self) -> bool {
        false
    }
    /// Return the PID(s) owning the currently focused foreground window(s), or
    /// `None` if foreground inspection is unavailable (falling back to
    /// process-table metering). An empty `Some` set means inspection succeeded
    /// and no application window currently holds foreground focus.
    fn foreground_pids(&mut self) -> Option<HashSet<u32>> {
        None
    }
    /// Whether [`WindowGuard::user_activity`] can detect OS idle and
    /// screen-lock state (used on platforms like Windows where input idle
    /// queries run inside the interactive user session).
    fn supports_idle_detection(&self) -> bool {
        false
    }
    /// Current user activity snapshot from the interactive desktop session, or
    /// `None` if not provided by the window guard.
    fn user_activity(&mut self) -> Option<UserActivity> {
        None
    }
    /// Whether [`WindowGuard::foreground_window`] can inspect the active
    /// foreground window title and PID on this desktop session.
    fn supports_foreground_context(&self) -> bool {
        false
    }
    /// Return the currently focused foreground window's owning PID and title,
    /// or `None` when unavailable (e.g. Linux Wayland, locked screen, headless).
    fn foreground_window(&mut self) -> Option<ForegroundWindow> {
        None
    }
    /// Best-effort minimize visible top-level windows belonging to `pid`
    /// (used by Focus Coach Stage 2 "Park & minimize").
    fn minimize_pid(&mut self, _pid: u32) -> bool {
        false
    }
}

/// Everything the daemon needs from the OS. `None` = not supported.
pub struct Platform {
    pub os: &'static str,
    pub system: Box<dyn System>,
    /// Where browser policies live on this OS.
    pub browsers: Option<Layout>,
    pub processes: Option<Box<dyn ProcessTable>>,
    pub windows: Option<Box<dyn WindowGuard>>,
    pub net: Option<Box<dyn NetGuard>>,
    pub admin: Option<Box<dyn AdminLockout>>,
}

impl Platform {
    pub fn capabilities(&self) -> Capabilities {
        let net = self.net.as_ref().map(|n| n.supported()).unwrap_or_default();
        let chromium_policies = self.browsers.as_ref().is_some_and(Layout::has_chromium);
        let firefox_policies = self.browsers.as_ref().is_some_and(|b| b.firefox.is_some());
        let browser_policies = chromium_policies || firefox_policies;
        let mut caps = Capabilities {
            os: self.os.into(),
            websites: self.system.hosts_file().is_some(),
            website_allowlist: browser_policies || net.filter,
            website_allowlist_network: net.filter,
            browser_policies,
            chromium_policies,
            firefox_policies,
            apps: self.processes.is_some(),
            app_allowlist: self.processes.as_ref().is_some_and(|p| p.knows_apps()),
            encrypted_dns: net.doh,
            https_filter: net.filter,
            tunnels: net.tunnels,
            freeze: self.system.can_lock_screen(),
            restart_lock: self.system.boot_id().is_some(),
            hardcore: self.admin.is_some(),
            usage_limit_apps: self.processes.is_some(),
            usage_limit_websites: net.filter,
            ..Capabilities::default()
        };
        self.refresh_session_capabilities(&mut caps);
        caps
    }

    /// Bring those parts of `caps` up to date that depend on who is signed in.
    /// The service starts before that.
    pub fn refresh_session_capabilities(&self, caps: &mut Capabilities) {
        let windows = self.windows.as_ref();
        caps.window_titles = windows.is_some_and(|w| w.available());
        caps.idle_detection = self.system.supports_idle_detection()
            || windows.is_some_and(|w| w.supports_idle_detection());
        caps.foreground_metering = windows.is_some_and(|w| w.supports_foreground_pids());
        caps.foreground_context = windows.is_some_and(|w| w.supports_foreground_context());
    }
}

/// The platform for the OS this binary was built for.
pub fn native(opts: &Options) -> Platform {
    #[cfg(target_os = "linux")]
    return linux::platform(opts);
    #[cfg(target_os = "macos")]
    return macos::platform(opts);
    #[cfg(windows)]
    return windows::platform(opts);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    return unsupported(opts);
}

/// The real hosts file of this OS.
pub fn system_hosts_file() -> PathBuf {
    #[cfg(windows)]
    return windows::hosts_path();
    #[cfg(target_os = "macos")]
    return PathBuf::from("/private/etc/hosts");
    #[cfg(not(any(windows, target_os = "macos")))]
    return PathBuf::from("/etc/hosts");
}

/// Default file locations for this OS.
pub fn default_paths() -> Paths {
    #[cfg(target_os = "linux")]
    return linux::paths();
    #[cfg(target_os = "macos")]
    return macos::paths();
    #[cfg(windows)]
    return windows::paths();
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    return Paths {
        state_dir: "/var/lib/deepwork".into(),
        config: "/etc/deepwork/config.json".into(),
    };
}

/// Lowest uid of a person's account, unless told otherwise.
pub const DEFAULT_UID_MIN: u32 = if cfg!(target_os = "macos") { 500 } else { 1000 };

/// Listens for clients at `path` until the process ends.
pub fn serve(
    path: &std::path::Path,
    server: &std::sync::Arc<crate::server::Server>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    return unix_ipc::serve(path, server);
    #[cfg(windows)]
    return windows::serve(path, server);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, server);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Whether the daemon runs with full privileges (root / SYSTEM).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // used by the Linux backend
pub fn is_privileged() -> bool {
    #[cfg(unix)]
    return unsafe { libc::geteuid() } == 0;
    #[cfg(not(unix))]
    return false;
}

/// A platform with nothing but a hosts file under `root`.
#[allow(dead_code)]
pub fn unsupported(opts: &Options) -> Platform {
    struct HostsOnly(PathBuf);
    impl System for HostsOnly {
        fn hosts_file(&self) -> Option<PathBuf> {
            Some(self.0.clone())
        }
    }
    Platform {
        os: std::env::consts::OS,
        system: Box::new(HostsOnly(opts.root.join("etc/hosts"))),
        browsers: None,
        processes: None,
        windows: None,
        net: None,
        admin: None,
    }
}

/// Run a command without waiting for it.
#[allow(dead_code)]
pub fn spawn_quiet(cmd: &str, args: &[&str]) {
    use std::process::{Command, Stdio};
    let child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests;
