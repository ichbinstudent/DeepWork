//! DeepWork daemon: runs with full privileges and enforces blocks.
//!
//! Everything OS-specific lives in [`platform`]; the rest is portable.

#[cfg(test)]
#[macro_use(make)]
extern crate deepwork_core;

mod browser;
mod coach;
mod enforcer;
mod hosts;
mod native_host;
mod persist;
mod platform;
mod procs;
mod server;
mod state;
mod webfilter;

use deepwork_core::Held;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use deepwork_core::protocol::DEFAULT_SOCKET;
use serde::Deserialize;

use crate::enforcer::Enforcer;
use crate::platform::Options;
use crate::state::Daemon;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

pub fn shutting_down() -> bool {
    SHUTDOWN.load(Ordering::Acquire)
}

#[cfg(windows)]
pub fn request_shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
}

#[cfg(unix)]
extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN.store(true, Ordering::Release);
}

#[cfg(unix)]
fn install_shutdown_handlers() {
    // SAFETY: `handle_shutdown_signal` only performs an async-signal-safe atomic store.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }
}

/// Write a file atomically (temp file + rename) with the given Unix mode
/// (ignored elsewhere).
///
/// The service runs as root, so it never follows a link that somebody else
/// could have put there: a symlinked target is written in place (keeping the
/// link) only when its directory belongs to administrators, and is replaced
/// otherwise. The temporary file is always created new, never opened through
/// an existing link. A file that is replaced keeps its security label
/// (SELinux's, on Linux).
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) && admin_only(dir) {
        return fs::write(path, data);
    }
    let tmp = dir.join(format!(
        ".{}.deepwork-tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = fs::remove_file(&tmp);
    {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, mode);
        let mut f = opts.open(&tmp)?;
        #[cfg(target_os = "linux")]
        copy_xattrs(path, &f, LABELS);
        f.write_all(data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
        .map(|()| {
            sync_dir(dir);
        })
        .or_else(|e| {
            // Some files can't be replaced, only rewritten: a mount point (e.g.
            // /etc/hosts in containers), or a file another program holds open.
            let _ = fs::remove_file(&tmp);
            rewrite_in_place(path, data).map_err(|_| e)
        })
}

/// Best-effort parent directory fsync so a rename survives sudden power loss.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Extended attributes a replacement takes over from the file it replaces:
/// security labels, such as SELinux's. `/etc/hosts`, for one, has its own,
/// which confined services need to read it.
#[cfg(target_os = "linux")]
const LABELS: &[&std::ffi::CStr] = &[c"security.selinux", c"security.SMACK64"];

/// Copies these extended attributes of the file at `from` (not following a
/// link), where it has them, to `to`. Best effort.
#[cfg(target_os = "linux")]
fn copy_xattrs(from: &Path, to: &fs::File, names: &[&std::ffi::CStr]) {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    let Ok(from) = std::ffi::CString::new(from.as_os_str().as_bytes()) else {
        return;
    };
    let mut buf = [0u8; 1024];
    for name in names {
        // SAFETY: nul-terminated strings and a buffer of the size given.
        unsafe {
            let n = libc::lgetxattr(
                from.as_ptr(),
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            );
            if let Ok(n) = usize::try_from(n) {
                libc::fsetxattr(to.as_raw_fd(), name.as_ptr(), buf.as_ptr().cast(), n, 0);
            }
        }
    }
}

/// Overwrite an existing file without following a symlink at `path`.
fn rewrite_in_place(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW);
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Read a file the service manages, following a symlink at `path` only when
/// [`write_atomic`] would follow it too: a link elsewhere could point the
/// service at any file on the system.
pub fn read_managed(path: &Path) -> std::io::Result<String> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        && !path.parent().is_some_and(admin_only)
    {
        return Err(std::io::Error::other(format!(
            "{} is a link in a folder that non-administrators can change",
            path.display()
        )));
    }
    fs::read_to_string(path)
}

/// Changes when somebody writes to a file: size, time and (on Unix) inode.
#[derive(PartialEq, Debug)]
pub struct FileStamp(u64, Option<std::time::SystemTime>, u64);

pub fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some(FileStamp(meta.len(), meta.modified().ok(), inode))
}

/// Whether only administrators can decide what `dir` is and what's in it:
/// every folder looked at on the way there, through links too, belongs to
/// root and nobody else may change it (on macOS, members of `admin` may: they
/// can get root anyway). Folders that don't exist yet count as safe, since
/// the service creates them. Elsewhere the service's own folders are made
/// admin-only by the platform module, so this is assumed.
pub fn admin_only(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let admin_gid = if cfg!(target_os = "macos") { 80 } else { 0 };
        let safe = |d: &Path| {
            fs::metadata(d).is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o002 == 0
                    && (m.mode() & 0o020 == 0 || m.gid() == 0 || m.gid() == admin_gid)
            })
        };
        let Ok(dir) = std::path::absolute(dir) else {
            return false;
        };
        let mut prefix = PathBuf::new();
        for part in dir.components() {
            prefix.push(part);
            match fs::canonicalize(&prefix) {
                Ok(real) if real.ancestors().all(safe) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
                _ => return false,
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        true
    }
}

/// Set Unix permissions (no-op on other systems).
pub fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Config {
    /// Who may control the service besides administrators: Unix user ids,
    /// or Windows SIDs.
    allowed_users: Vec<server::UserId>,
}

/// The users allowed to control the service besides administrators. A
/// config file that is missing, can't be read or lists nobody leaves only
/// administrators in, never everyone.
fn allowed_users(path: &Path) -> Vec<server::UserId> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            eprintln!(
                "deepwork: cannot read {} ({e}); only administrators may control DeepWork \
                 (add users with deepwork-daemon --allow-user)",
                path.display()
            );
            return vec![];
        }
    };
    match serde_json::from_str::<Config>(&text) {
        Ok(c) => {
            if c.allowed_users.is_empty() {
                eprintln!(
                    "deepwork: {} lists no users; only administrators may control DeepWork",
                    path.display()
                );
            }
            c.allowed_users
        }
        Err(e) => {
            eprintln!(
                "deepwork: {} is invalid ({e}); only administrators may control DeepWork until it is fixed",
                path.display()
            );
            vec![]
        }
    }
}

/// Allow more open files than the usual 1024: the web filter needs two per
/// connection it relays.
#[cfg(unix)]
fn raise_open_files_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: valid pointer to an rlimit.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < limit.rlim_max
        {
            limit.rlim_cur = limit.rlim_max.min(65_536);
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: deepwork-daemon [--sandbox DIR [--keep-apps]] [--socket PATH] [--net] [--filter-uid-min N]\n                       \
         [--proxy-ports TLS,HTTP] [--cleanup [--force-recovery]] [--allow-user ID]\n\n  \
         --sandbox DIR         keep all files under DIR and don't touch the system (for testing)\n  \
         --keep-apps           with --sandbox, don't close the apps and windows that a block is for\n  \
         --socket PATH         listen on PATH instead of the default socket\n  \
         --net                 manage the firewall and HTTPS filter even in the sandbox\n  \
         --filter-uid-min N    lowest uid of a person's account: only their processes are\n                        \
       network-filtered or closed by app blocks (default {uid_min})\n  \
         --proxy-ports T,H     ports of the HTTPS and HTTP filter (default: any free ports)\n  \
         --cleanup             remove blocks from the hosts file, browser policies and the firewall,\n                        \
       and give administrator rights back (hardcore mode), then exit\n                        \
       (refuses while a block is locked, a freeze is active, or state cannot be read)\n  \
         --force-recovery      with --cleanup, bypass active lock checks only in a rescue or\n                        \
       single-user environment\n  \
         --allow-user ID       let a user control DeepWork (a uid, or a SID on Windows), then exit\n  \
         --native-host         run as a read-only browser extension native messaging host on stdio",
        uid_min = platform::DEFAULT_UID_MIN
    );
    std::process::exit(2)
}

#[cfg(any(target_os = "linux", test))]
fn is_rescue_cmdline(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|token| {
        matches!(
            token,
            "single"
                | "S"
                | "s"
                | "1"
                | "rescue"
                | "emergency"
                | "systemd.unit=rescue.target"
                | "systemd.unit=emergency.target"
                | "init=/bin/sh"
                | "init=/bin/bash"
        )
    })
}

#[cfg(target_os = "linux")]
fn is_rescue_environment() -> bool {
    if fs::read_to_string("/proc/cmdline").is_ok_and(|cmdline| is_rescue_cmdline(&cmdline)) {
        return true;
    }
    for bin in ["/usr/bin/systemctl", "/bin/systemctl"] {
        if Path::new(bin).exists() {
            for target in ["rescue.target", "emergency.target"] {
                if std::process::Command::new(bin)
                    .args(["is-active", "--quiet", target])
                    .status()
                    .is_ok_and(|s| s.success())
                {
                    return true;
                }
            }
            break;
        }
    }
    false
}

#[cfg(windows)]
fn is_rescue_environment() -> bool {
    // SAFETY: GetSystemMetrics(SM_CLEANBOOT) is a read-only system query:
    // 0 = normal boot, 1 = Fail-safe boot, 2 = Fail-safe with network.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows_sys::Win32::UI::WindowsAndMessaging::SM_CLEANBOOT,
        ) != 0
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn is_rescue_environment() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootargs"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .is_some_and(|args| args.split_whitespace().any(|t| t == "-s"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn active_lock_reason(persisted: &state::Persisted, now: f64, boot_id: &str) -> Option<String> {
    if persisted.frozen_until > now {
        return Some("a freeze is active".into());
    }
    if persisted.settings.freeze_schedule_enabled
        && now >= persisted.freeze_skip_until
        && deepwork_core::model::schedule_window(&persisted.settings.freeze_schedule, now).is_some()
    {
        return Some("a freeze is active".into());
    }
    if let Some(b) = persisted.blocks.iter().find(|b| b.locked(now, boot_id)) {
        return Some(format!("block “{}” is locked", b.config.name));
    }
    None
}

/// Enforce fail-closed lock policy before running `enforcer.cleanup()`.
fn check_cleanup_allowed(
    state_file: &Path,
    now: f64,
    mono: f64,
    zone: deepwork_core::model::TimeZone,
    boot_id: &str,
    force_recovery: bool,
    in_rescue: bool,
) -> Result<(), String> {
    let blocked_reason = match persist::load_for_cleanup(state_file) {
        Ok(persisted) => {
            let mut daemon = Daemon::new_at(
                persisted,
                boot_id.to_string(),
                deepwork_core::protocol::Capabilities {
                    freeze: true,
                    ..deepwork_core::protocol::Capabilities::default()
                },
                now,
            );
            daemon.sync_clock_and_zone(now, mono, zone);
            active_lock_reason(&daemon.p, now, boot_id)
        }
        Err(e) => Some(format!("cannot read state safely ({e})")),
    };
    let Some(reason) = blocked_reason else {
        return Ok(());
    };
    if force_recovery {
        if in_rescue {
            eprintln!(
                "deepwork: --force-recovery accepted in rescue/single-user environment ({reason})"
            );
            return Ok(());
        }
        return Err(format!(
            "cleanup refused: {reason}; --force-recovery is only permitted in a rescue or single-user environment"
        ));
    }
    Err(format!(
        "cleanup refused: {reason}. Wait until locks end, or run --cleanup --force-recovery from a rescue shell"
    ))
}

fn main() {
    // Only root may write to the folders it creates, however it is started.
    // SAFETY: umask only sets this process's file mode mask and can't fail.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o022);
    }
    // Started by the Windows service control manager.
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("--service") {
        if let Err(e) = platform::windows::service::run(run) {
            eprintln!("deepwork: cannot run as a service: {e}");
            std::process::exit(1);
        }
        return;
    }
    // Started by the service in a person's session.
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(platform::windows::procs::CLOSE_WINDOWS) {
        platform::windows::procs::close_windows_command(std::env::args().nth(2));
        return;
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(platform::windows::procs::CLOSE_WINDOW_TITLES) {
        platform::windows::procs::close_window_titles_command(std::env::args().nth(2));
        return;
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(platform::windows::procs::SESSION_GUARD) {
        platform::windows::procs::session_guard_command();
        return;
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(platform::windows::LOCK_SCREEN) {
        platform::windows::lock_screen_command();
        return;
    }
    run();
}

/// Add a user to `allowed_users` in the config file, keeping its other
/// settings. On Windows, entries from before full SIDs (bare numbers) are
/// dropped: they could match the wrong account.
fn allow_user(path: &Path, id: &str) -> std::io::Result<()> {
    let user: server::UserId = match id.parse::<u32>() {
        Ok(uid) if !cfg!(windows) => server::UserId::Uid(uid),
        _ if cfg!(windows) && !id.to_ascii_uppercase().starts_with("S-1-") => {
            return Err(std::io::Error::other(format!("{id} is not a SID")));
        }
        _ => server::UserId::Sid(id.to_string()),
    };
    let mut config: serde_json::Value = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    let mut list: Vec<serde_json::Value> = config
        .get("allowed_users")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    if cfg!(windows) {
        list.retain(|v| v.is_string());
    }
    let new = match &user {
        server::UserId::Uid(uid) => serde_json::json!(uid),
        server::UserId::Sid(sid) => serde_json::json!(sid),
    };
    let known = list.iter().any(|v| match (v, &new) {
        (serde_json::Value::String(a), serde_json::Value::String(b)) => a.eq_ignore_ascii_case(b),
        (a, b) => a == b,
    });
    if !known {
        list.push(new);
    }
    config["allowed_users"] = serde_json::Value::Array(list);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(&config).unwrap_or_default();
    write_atomic(path, text.as_bytes(), 0o644)
}

#[derive(Debug)]
enum CliAction {
    Version,
    AllowUser {
        opts: Options,
        config_path: PathBuf,
        id: String,
    },
    Cleanup {
        opts: Options,
        force_recovery: bool,
    },
    NativeHost {
        socket: PathBuf,
    },
    Serve {
        opts: Options,
        config_path: PathBuf,
        socket: PathBuf,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    Usage,
    Message(&'static str),
}

fn parse_proxy_ports(value: &str) -> Result<(u16, u16), CliError> {
    let (t, h) = value.split_once(',').ok_or(CliError::Usage)?;
    let tls = t.parse().map_err(|_| CliError::Usage)?;
    let http = h.parse().map_err(|_| CliError::Usage)?;
    Ok((tls, http))
}

fn parse_cli_args<I, S>(args: I, defaults: platform::Paths) -> Result<CliAction, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut opts = Options {
        root: PathBuf::from("/"),
        state_dir: defaults.state_dir,
        sandbox: false,
        keep_apps: false,
        force_net: false,
        filter_uid_min: platform::DEFAULT_UID_MIN,
        filter_ports: (0, 0),
    };
    let mut config_path = defaults.config;
    let mut socket: Option<PathBuf> = None;
    let mut cleanup = false;
    let mut force_recovery = false;
    let mut native_host = false;
    let mut allow: Option<String> = None;
    let mut args = args
        .into_iter()
        .map(Into::into)
        .filter(|a| a != "--service");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--allow-user" => allow = Some(args.next().ok_or(CliError::Usage)?),
            "--sandbox" => {
                let dir = PathBuf::from(args.next().ok_or(CliError::Usage)?);
                opts.state_dir = dir.join("state");
                config_path = dir.join("config.json");
                socket.get_or_insert_with(|| dir.join("deepwork.sock"));
                opts.root = dir;
                opts.sandbox = true;
            }
            "--keep-apps" => opts.keep_apps = true,
            "--socket" => socket = Some(args.next().ok_or(CliError::Usage)?.into()),
            "--cleanup" => cleanup = true,
            "--force-recovery" => force_recovery = true,
            "--native-host" => native_host = true,
            "--net" => opts.force_net = true,
            "--filter-uid-min" => {
                opts.filter_uid_min = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or(CliError::Usage)?;
            }
            "--proxy-ports" => {
                let v = args.next().ok_or(CliError::Usage)?;
                opts.filter_ports = parse_proxy_ports(&v)?;
            }
            "--version" => return Ok(CliAction::Version),
            // Chromium passes the calling extension origin (chrome-extension://...)
            // and `--parent-window=<hwnd>` on Windows, while Firefox passes the
            // native manifest path / extension ID as trailing positional arguments.
            other
                if native_host
                    && (!other.starts_with("--") || other.starts_with("--parent-window=")) => {}
            _ => return Err(CliError::Usage),
        }
    }
    if force_recovery && !cleanup {
        return Err(CliError::Message(
            "--force-recovery may only be used with --cleanup",
        ));
    }
    if opts.keep_apps && !opts.sandbox {
        return Err(CliError::Message(
            "--keep-apps may only be used with --sandbox",
        ));
    }
    if let Some(id) = allow {
        return Ok(CliAction::AllowUser {
            opts,
            config_path,
            id,
        });
    }
    if native_host {
        let socket = socket.unwrap_or_else(|| DEFAULT_SOCKET.into());
        return Ok(CliAction::NativeHost { socket });
    }
    if cleanup {
        return Ok(CliAction::Cleanup {
            opts,
            force_recovery,
        });
    }
    let socket = socket.unwrap_or_else(|| DEFAULT_SOCKET.into());
    Ok(CliAction::Serve {
        opts,
        config_path,
        socket,
    })
}

fn prepare_data_dir(opts: &Options) -> Result<(), String> {
    // Windows: the data folder must belong to administrators before
    // anything in it is trusted or written (any user may create folders in
    // C:\ProgramData, so it might be theirs).
    #[cfg(windows)]
    if !opts.sandbox {
        platform::windows::prepare_data_dir(&opts.state_dir).map_err(|e| {
            format!(
                "cannot make {} safe: {e}",
                opts.state_dir.parent().unwrap_or(&opts.state_dir).display()
            )
        })?;
    }
    #[cfg(not(windows))]
    let _ = opts;
    Ok(())
}

fn run_allow_user(opts: &Options, config_path: &Path, id: &str) -> Result<(), String> {
    prepare_data_dir(opts)?;
    allow_user(config_path, id)
        .map_err(|e| format!("cannot update {}: {e}", config_path.display()))?;
    println!("{id} may now control DeepWork (restart the service to apply).");
    Ok(())
}

fn prepare_runtime(opts: &Options) -> Result<(PathBuf, Enforcer), String> {
    prepare_data_dir(opts)?;
    fs::create_dir_all(&opts.state_dir)
        .map_err(|e| format!("cannot create {}: {e}", opts.state_dir.display()))?;
    let _ = set_mode(&opts.state_dir, 0o700);
    #[cfg(unix)]
    raise_open_files_limit();

    let platform = platform::native(opts);
    // The sandbox starts from a copy of the real hosts file.
    if opts.sandbox
        && let Some(hosts) = platform.system.hosts_file()
        && !hosts.exists()
    {
        let _ = fs::create_dir_all(hosts.parent().unwrap());
        let _ = fs::copy(platform::system_hosts_file(), &hosts);
    }
    let state_file = opts.state_dir.join("state.json");
    let enforcer = Enforcer::new(platform, opts);
    Ok((state_file, enforcer))
}

fn run_cleanup(opts: &Options, force_recovery: bool) -> Result<(), String> {
    let (state_file, mut enforcer) = prepare_runtime(opts)?;
    let boot_id = enforcer.boot_id();
    check_cleanup_allowed(
        &state_file,
        deepwork_core::now(),
        steady_seconds(),
        deepwork_core::model::system_zone(),
        &boot_id,
        force_recovery,
        is_rescue_environment(),
    )?;
    enforcer
        .cleanup()
        .map_err(|e| format!("cleanup failed: {e}"))?;
    println!("DeepWork blocks removed from the system.");
    Ok(())
}

fn format_startup_banner(caps: &deepwork_core::protocol::Capabilities, socket: &Path) -> String {
    let missing: Vec<&str> = [
        ("apps", caps.apps),
        ("window titles", caps.window_titles),
        ("browser policies", caps.browser_policies),
        ("encrypted DNS blocking", caps.encrypted_dns),
        ("HTTPS filter", caps.https_filter),
        ("freeze", caps.freeze),
        ("hardcore", caps.hardcore),
    ]
    .iter()
    .filter(|(_, ok)| !ok)
    .map(|(name, _)| *name)
    .collect();
    format!(
        "deepwork: daemon {} running on {}, socket {}{}",
        deepwork_core::VERSION,
        caps.os,
        socket.display(),
        if missing.is_empty() {
            String::new()
        } else {
            format!(" (not available here: {})", missing.join(", "))
        }
    )
}

fn run_daemon(opts: &Options, config_path: &Path, socket: PathBuf) -> Result<(), String> {
    let (state_file, mut enforcer) = prepare_runtime(opts)?;
    let loaded = persist::load(&state_file)?;
    // A sandbox without a config file is a developer's test: anyone may use it.
    let allowed = if opts.sandbox && !config_path.exists() {
        None
    } else {
        Some(allowed_users(config_path))
    };

    let caps = enforcer.capabilities();
    let mut daemon_state = Daemon::with_sessions(
        loaded.persisted,
        loaded.sessions,
        enforcer.boot_id(),
        caps.clone(),
        deepwork_core::now(),
    );
    daemon_state.state_recovery = loaded.recovery;
    match coach::CoachRuntime::open(&opts.state_dir, deepwork_core::now()) {
        Ok(coach_rt) => daemon_state.set_coach(coach_rt),
        Err(e) => {
            eprintln!("deepwork: Focus Coach database unavailable ({e}); using in-memory fallback")
        }
    }
    daemon_state.sync_clock_and_zone(
        deepwork_core::now(),
        steady_seconds(),
        deepwork_core::model::system_zone(),
    );
    let daemon = Arc::new(RwLock::new(daemon_state));
    let saver = Arc::new(persist::Saver::new(state_file, daemon.clone()));
    #[cfg(unix)]
    install_shutdown_handlers();

    let server = server::Server::new(daemon.clone(), saver.clone(), allowed);
    let path = socket.clone();
    std::thread::spawn(move || {
        if let Err(e) = platform::serve(&path, &server) {
            eprintln!("deepwork: socket {} failed: {e}", path.display());
            std::process::exit(1);
        }
    });
    eprintln!("{}", format_startup_banner(&caps, &socket));

    run_enforcement_loop(
        &daemon,
        &mut enforcer,
        &saver,
        shutting_down,
        Duration::from_millis(100),
    );
    Ok(())
}

fn run() {
    let action = match parse_cli_args(std::env::args().skip(1), platform::default_paths()) {
        Ok(action) => action,
        Err(CliError::Usage) => usage(),
        Err(CliError::Message(msg)) => {
            eprintln!("deepwork: {msg}");
            usage();
        }
    };
    let result = match action {
        CliAction::Version => {
            println!("deepwork-daemon {}", deepwork_core::VERSION);
            Ok(())
        }
        CliAction::AllowUser {
            opts,
            config_path,
            id,
        } => run_allow_user(&opts, &config_path, &id),
        CliAction::Cleanup {
            opts,
            force_recovery,
        } => run_cleanup(&opts, force_recovery),
        CliAction::NativeHost { socket } => native_host::run(&socket),
        CliAction::Serve {
            opts,
            config_path,
            socket,
        } => run_daemon(&opts, &config_path, socket),
    };
    if let Err(e) = result {
        eprintln!("deepwork: {e}");
        std::process::exit(1);
    }
}

/// How often to look what the current sessions support (seconds).
const CAPABILITIES_EVERY: f64 = 10.0;
/// How often to sample desktop foreground window context for Focus Coach (seconds).
const COACH_SAMPLE_EVERY: f64 = 2.0;

fn run_enforcement_loop(
    daemon: &Arc<RwLock<Daemon>>,
    enforcer: &mut Enforcer,
    saver: &persist::Saver,
    should_stop: impl Fn() -> bool,
    sleep_step: Duration,
) {
    let mut prev_mono: Option<f64> = None;
    let mut caps_checked = f64::NEG_INFINITY;
    let mut coach_sampled = f64::NEG_INFINITY;
    let mut cached_fg: Option<coach::DesktopForeground> = None;
    while !should_stop() {
        let wall = deepwork_core::now();
        let mono = steady_seconds();
        let mono_dt = prev_mono.map(|p| (mono - p).max(0.0)).unwrap_or(0.0);
        prev_mono = Some(mono);
        let (needs_activity, coach_active) = {
            let d = daemon.read().held();
            (d.needs_user_activity(wall), d.is_coach_active())
        };
        let activity = if needs_activity {
            enforcer.user_activity()
        } else {
            None
        };
        if coach_active {
            if mono - coach_sampled >= COACH_SAMPLE_EVERY {
                coach_sampled = mono;
                cached_fg = enforcer.foreground_context();
            }
        } else {
            cached_fg = None;
            coach_sampled = f64::NEG_INFINITY;
        }
        let (plan, user_active, minimize_pids) = {
            let mut d = daemon.write().held();
            let active = d.is_user_active(activity);
            let minimize = if coach_active {
                d.tick_coach(wall, mono_dt, active, cached_fg.as_ref())
            } else {
                Vec::new()
            };
            let plan = d.tick_clock(wall, mono, active);
            (plan, active, minimize)
        };
        for pid in minimize_pids {
            enforcer.minimize_window(pid);
        }

        let outcome = enforcer.apply_shared(&plan);
        let website_blocks = enforcer.drain_blocked_websites();
        let new_caps = (mono - caps_checked >= CAPABILITIES_EVERY).then(|| {
            caps_checked = mono;
            let mut caps = daemon.read().held().caps.clone();
            enforcer.refresh_session_capabilities(&mut caps);
            caps
        });

        {
            let mut d = daemon.write().held();
            if !outcome.kills.is_empty() {
                d.record_kills(wall, outcome.kills);
            }
            if !outcome.site_blocks.is_empty() {
                d.record_site_blocks(wall, outcome.site_blocks);
            }
            if !outcome.window_closes.is_empty() {
                d.record_window_closes(wall, outcome.window_closes);
            }
            if !website_blocks.is_empty() {
                d.record_website_blocks(wall, website_blocks);
            }
            d.record_metered_usage(wall, mono_dt, &outcome.active_metered_blocks, user_active);
            if let Some(caps) = new_caps {
                d.caps = caps;
            }
            d.net = enforcer.net_status();
            d.browser_policies = enforcer.browser_policy_status();
            d.hardcore = enforcer.hardcore_status();
        }
        saver.save_if_needed();

        for _ in 0..10 {
            if should_stop() {
                break;
            }
            std::thread::sleep(sleep_step);
        }
    }
    {
        let mut d = daemon.write().held();
        let now = deepwork_core::now();
        d.shutdown_coach(now);
        d.finalize_open_sessions(now);
    }
    saver.flush();
}

/// Whether [`steady_seconds`] measures time since OS boot (persisting across
/// daemon restarts on the same boot) rather than process-local uptime.
pub(crate) const STEADY_IS_BOOT_TIME: bool =
    cfg!(any(target_os = "linux", target_os = "macos", windows));

/// Seconds on a clock that nobody can set but that keeps counting while the
/// computer sleeps. The tick loop and IPC handlers compare it with the wall
/// clock to notice the clock being moved; a clock that stopped during sleep
/// (like `Instant` on Linux) would make every suspend look like the clock
/// jumping forward, and a scheduled block would then run on for as long as the
/// computer slept.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn steady_seconds() -> f64 {
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    // On macOS CLOCK_MONOTONIC counts sleep (CLOCK_UPTIME_RAW doesn't).
    #[cfg(target_os = "macos")]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid timespec to write to; the clock always exists.
    unsafe { libc::clock_gettime(CLOCK, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

/// On Windows `GetTickCount64` counts sleep and persists across daemon restarts
/// on the same boot.
#[cfg(windows)]
pub(crate) fn steady_seconds() -> f64 {
    // SAFETY: `GetTickCount64` takes no parameters and has no failure mode.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() as f64 / 1000.0 }
}

/// Fallback for other platforms: process-local monotonic clock.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn steady_seconds() -> f64 {
    use std::time::Instant;
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

#[cfg(test)]
mod tests;
