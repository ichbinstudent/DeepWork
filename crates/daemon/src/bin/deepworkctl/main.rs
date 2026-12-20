//! Command-line control for DeepWork.

use std::io::{BufRead, IsTerminal, Read, Write};

use deepwork_core::client::{Client, ClientError};
use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, LockKind, MAX_COOLDOWN_MINUTES, MIN_COOLDOWN_MINUTES, normalize_app_rule,
    normalize_domain,
};
use deepwork_core::protocol::{
    BlockStatus, ErrorCode, ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME, UnlockScope,
};
use deepwork_core::{format_duration, format_time, now};

const USAGE: &str = "usage: deepworkctl <command>

  status                 show blocks and what's running
  start <block> <min> [--yes]
                         start a block for <min> minutes (--yes skips Strict/Hardcore prompt)
  stop <block>           stop a block (unlocked active blocks require a cooldown;
                         Strict/Hardcore blocks can be undone within 60s)
  unlock <block> [session|settings]
                         unlock a block's session (default) or settings with a
                         random-text, password, or cooldown lock
  cancel-unlock <block>  cancel a pending cooldown unlock request
  freeze <min>           lock the whole computer for <min> minutes
  locked                 exit 0 if locked/frozen, 1 if unlocked, 2 on error
  lists                  show the built-in filter lists
  add <name> [--lock none|random|cooldown|strict] [--cooldown <min>] <site|list:ID|app:NAME|only:PATH>...
                         create a block (defaults to --lock random), e.g. add Social list:social
                         reddit.com app:steam; only:PATH blocks every app except the ones named
                         so (on Linux, a canonical root-owned executable path such as
                         /usr/bin/firefox)
  delete <block>         delete a block (unlocked active blocks require a cooldown)
  export [--include-stats] [FILE|-]
                         export blocks, settings (and optionally stats) as JSON
  import [--mode merge|replace] [--include-stats] <FILE|->
                         import a JSON backup (defaults to --mode merge)
  --help, -h, help       show this help
  --version              show the version

<block> is a block's name or id.";

/// Build a block from `add` arguments.
fn parse_add(name: &str, rest: &[&str]) -> Result<BlockConfig, String> {
    let mut cfg = BlockConfig {
        name: name.to_string(),
        ..BlockConfig::default()
    };
    let mut args = rest.iter();
    while let Some(a) = args.next() {
        if *a == "--lock" {
            cfg.lock = match args.next().copied() {
                Some("none") => LockKind::None,
                Some("random") => LockKind::Random,
                Some("cooldown") => LockKind::Cooldown,
                Some("strict") => LockKind::Strict,
                _ => return Err("--lock takes none, random, cooldown or strict".into()),
            };
        } else if *a == "--cooldown" {
            let mins: u32 = args
                .next()
                .ok_or_else(|| {
                    format!("--cooldown requires minutes ({MIN_COOLDOWN_MINUTES}–{MAX_COOLDOWN_MINUTES})")
                })?
                .parse()
                .map_err(|_| "--cooldown minutes must be a number".to_string())?;
            if !(MIN_COOLDOWN_MINUTES..=MAX_COOLDOWN_MINUTES).contains(&mins) {
                return Err(format!(
                    "--cooldown must be between {MIN_COOLDOWN_MINUTES} and {MAX_COOLDOWN_MINUTES} minutes"
                ));
            }
            cfg.cooldown_minutes = mins;
        } else if let Some(id) = a.strip_prefix("list:").or_else(|| a.strip_prefix('@')) {
            if lists::get(id).is_none() {
                return Err(format!("no filter list “{id}” (see: deepworkctl lists)"));
            }
            cfg.lists.push(id.to_string());
        } else if let Some((mode, app)) = a
            .strip_prefix("app:")
            .map(|app| (AppMode::Block, app))
            .or_else(|| a.strip_prefix("only:").map(|app| (AppMode::Allow, app)))
        {
            if !cfg.apps.is_empty() && cfg.app_mode != mode {
                return Err("a block either blocks apps (app:) or allows only some (only:)".into());
            }
            cfg.app_mode = mode;
            cfg.apps
                .push(normalize_app_rule(app, mode).map_err(|e| format!("{a}: {e}"))?);
        } else {
            cfg.websites
                .push(normalize_domain(a).map_err(|e| format!("{a}: {e}"))?);
        }
    }
    if cfg.websites.is_empty() && cfg.lists.is_empty() && cfg.apps.is_empty() {
        return Err("name at least one website, list:ID, app:NAME or only:NAME".into());
    }
    Ok(cfg)
}

#[derive(Debug, PartialEq, Eq)]
struct ExportArgs {
    include_stats: bool,
    output: Option<String>,
}

fn parse_export_args(args: &[&str]) -> Result<ExportArgs, String> {
    let mut include_stats = false;
    let mut output: Option<String> = None;
    for &arg in args {
        if arg == "--include-stats" {
            include_stats = true;
        } else if arg != "-" && arg.starts_with('-') {
            return Err(format!("unknown export option “{arg}”"));
        } else if output.is_some() {
            return Err("export takes at most one output file".into());
        } else {
            output = Some(arg.to_string());
        }
    }
    Ok(ExportArgs {
        include_stats,
        output,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct ImportArgs {
    mode: ImportMode,
    include_stats: bool,
    input: String,
}

fn parse_import_args(args: &[&str]) -> Result<ImportArgs, String> {
    let mut mode = ImportMode::Merge;
    let mut include_stats = false;
    let mut input: Option<String> = None;
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        match arg {
            "--include-stats" => include_stats = true,
            "--mode" => {
                mode = match iter.next() {
                    Some("merge") => ImportMode::Merge,
                    Some("replace") => ImportMode::Replace,
                    _ => return Err("--mode takes merge or replace".into()),
                };
            }
            a if a != "-" && a.starts_with('-') => {
                return Err(format!("unknown import option “{a}”"));
            }
            a => {
                if input.is_some() {
                    return Err("import takes exactly one input file".into());
                }
                input = Some(a.to_string());
            }
        }
    }
    let input = input.ok_or_else(|| "import requires a file path or “-” for stdin".to_string())?;
    Ok(ImportArgs {
        mode,
        include_stats,
        input,
    })
}

fn read_bounded_bundle(mut reader: impl Read) -> Result<ExportBundle, String> {
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take(MAX_IPC_FRAME as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read input: {e}"))?;
    if buf.len() > MAX_IPC_FRAME {
        return Err(format!(
            "backup file exceeds the {} MiB transfer limit",
            MAX_IPC_FRAME >> 20
        ));
    }
    serde_json::from_slice(&buf).map_err(|e| format!("invalid backup JSON: {e}"))
}

fn format_import_summary(report: &ImportReport) -> String {
    let mut parts = Vec::new();
    if report.blocks_added > 0 {
        parts.push(format!("{} added", report.blocks_added));
    }
    if report.blocks_updated > 0 {
        parts.push(format!("{} updated", report.blocks_updated));
    }
    if report.blocks_skipped > 0 {
        parts.push(format!("{} unchanged", report.blocks_skipped));
    }
    if report.settings_applied {
        parts.push("settings applied".into());
    }
    if report.stats_days_merged > 0 {
        parts.push(format!("{} stats days merged", report.stats_days_merged));
    }
    if parts.is_empty() {
        "Nothing to import.".into()
    } else {
        format!("Imported: {}.", parts.join(", "))
    }
}

/// Parse `start` arguments: `<block> <min>` plus optional `--yes` / `-y`.
fn parse_start<'a>(rest: &[&'a str]) -> Result<(&'a str, u32, bool), String> {
    let mut yes = false;
    let mut positional = Vec::new();
    for &arg in rest {
        if arg == "--yes" || arg == "-y" {
            yes = true;
        } else {
            positional.push(arg);
        }
    }
    let [key, mins] = positional.as_slice() else {
        return Err("usage: deepworkctl start <block> <min> [--yes]".into());
    };
    let m: u32 = mins
        .parse()
        .map_err(|_| "minutes must be a number".to_string())?;
    Ok((key, m, yes))
}

fn confirm_strict_start(
    block: &BlockStatus,
    minutes: u32,
    t: f64,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> std::io::Result<bool> {
    let end = (t + minutes as f64 * 60.0).max(block.window_end.unwrap_or(0.0));
    let _ = writeln!(
        writer,
        "Starting {} block “{}” for {} (unlocks at {}).",
        block.config.lock.label(),
        block.config.name,
        format_duration(minutes as f64 * 60.0),
        format_time(end),
    );
    let _ = writeln!(writer, "Lock rule: {}.", block.config.lock.description());
    if !block.active {
        let _ = writeln!(
            writer,
            "You will have a 60-second undo grace window to stop it before the lock arms."
        );
    }
    write!(writer, "Confirm start? [y/N]: ")?;
    writer.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

fn find<'a>(blocks: &'a [BlockStatus], key: &str) -> Result<&'a BlockStatus, String> {
    if let Some(b) = blocks.iter().find(|b| b.id == key) {
        return Ok(b);
    }
    let matches: Vec<&BlockStatus> = blocks
        .iter()
        .filter(|b| b.config.name.eq_ignore_ascii_case(key))
        .collect();
    match matches.as_slice() {
        [] => Err(format!("no such block “{key}”")),
        [one] => Ok(one),
        many => {
            let ids = many
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "multiple blocks match “{key}” (IDs: {ids}); specify a block ID instead"
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageOutput {
    Stdout,
    Stderr,
}

fn usage_exit(args: &[&str]) -> (i32, UsageOutput) {
    match args {
        ["--help"] | ["-h"] | ["help"] => (0, UsageOutput::Stdout),
        _ => (2, UsageOutput::Stderr),
    }
}

fn break_remaining(b: &BlockStatus, now: f64) -> Option<f64> {
    let manual = (b.pause_until > now).then(|| (b.pause_until - now).max(0.0));
    let pomo = b
        .pomodoro
        .and_then(|(on_break, secs)| on_break.then(|| secs.max(0.0)));
    match (manual, pomo) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn lock_kind_label(lock: LockKind) -> Option<&'static str> {
    match lock {
        LockKind::None => None,
        LockKind::Random => Some("random"),
        LockKind::Password => Some("password"),
        LockKind::Cooldown => Some("cooldown"),
        LockKind::Restart => Some("restart"),
        LockKind::Strict => Some("strict"),
        LockKind::Hardcore => Some("hardcore"),
    }
}

fn format_status_line(b: &BlockStatus, now: f64) -> String {
    let mut state = if b.on_break {
        match break_remaining(b, now) {
            Some(rem) => format!("on break, {} left", format_duration(rem)),
            None => "on break".to_string(),
        }
    } else if let Some(end) = b.window_end.filter(|_| b.active) {
        format!("active, {} left", format_duration(end - now))
    } else {
        "off".to_string()
    };
    if b.undo_grace_until > now {
        state.push_str(&format!(
            " (undo grace: {}s)",
            (b.undo_grace_until - now).ceil() as u64
        ));
    } else if b.cooldown_claim_until > now {
        state.push_str(&format!(
            " (cooldown ready: {} to confirm)",
            format_duration(b.cooldown_claim_until - now)
        ));
    } else if b.cooldown_unlock_at > now {
        state.push_str(&format!(
            " (cooldown: {} left)",
            format_duration(b.cooldown_unlock_at - now)
        ));
    }
    let sites = match b.config.allowed_websites() {
        Some([]) => "all sites".to_string(),
        Some(allowed) => format!("all sites but {}", allowed.len()),
        None => format!("{} sites", b.config.effective_websites().len()),
    };
    let apps = match b.config.allowed_apps() {
        Some([]) => "all apps".to_string(),
        Some(allowed) => format!("all apps but {}", allowed.len()),
        None => format!("{} apps", b.config.effective_apps().len()),
    };
    let lock = if b.locked {
        let kind = b
            .lock_reason
            .filter(|&k| k != LockKind::None)
            .unwrap_or(b.config.lock);
        match lock_kind_label(kind) {
            Some(label) => format!("   (lock: {label})"),
            None => "   (locked)".to_string(),
        }
    } else {
        String::new()
    };
    format!(
        "{} {:<24} {:<26} {sites}, {apps}{}{lock}   [{}]",
        if b.locked { "🔒" } else { "  " },
        b.config.name,
        state,
        if b.config.lists.is_empty() {
            String::new()
        } else {
            format!(" (lists: {})", b.config.lists.join(", "))
        },
        b.id
    )
}

fn format_start_message(
    before: &BlockStatus,
    after: Option<&BlockStatus>,
    minutes: u32,
    now: f64,
) -> String {
    if !before.active {
        return format!(
            "Started “{}” for {}",
            before.config.name,
            format_duration(minutes as f64 * 60.0)
        );
    }
    let before_end = before.window_end.unwrap_or(before.session_until);
    let after_end = after
        .and_then(|a| a.window_end)
        .unwrap_or_else(|| after.map_or(before_end, |a| a.session_until));
    let remaining = format_duration((after_end - now).max(0.0));
    if after_end > before_end {
        format!("Extended “{}” ({remaining} left)", before.config.name)
    } else {
        format!(
            "“{}” is already active ({remaining} left; unchanged)",
            before.config.name
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UnlockPrompt {
    Masked(String),
    Visible(String),
}

fn unlock_prompt(block: &BlockStatus, challenge: &str) -> UnlockPrompt {
    let lock = block
        .lock_reason
        .filter(|&k| k != LockKind::None)
        .unwrap_or(block.config.lock);
    if lock == LockKind::Password {
        UnlockPrompt::Masked(format!("Password to unlock “{}”: ", block.config.name))
    } else {
        UnlockPrompt::Visible(format!(
            "Type this text to unlock “{}”:\n\n{challenge}\n",
            block.config.name
        ))
    }
}

#[cfg(unix)]
struct EchoGuard {
    fd: libc::c_int,
    original: libc::termios,
}

#[cfg(unix)]
impl EchoGuard {
    fn disable() -> Option<Self> {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        let fd = libc::STDIN_FILENO;
        let mut original = std::mem::MaybeUninit::<libc::termios>::zeroed();
        // SAFETY: `fd` is `STDIN_FILENO` and `original` is a valid pointer to `termios`.
        if unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: `tcgetattr` succeeded and initialized `original`.
        let original = unsafe { original.assume_init() };
        let mut hidden = original;
        hidden.c_lflag &= !libc::ECHO;
        // SAFETY: `fd` is `STDIN_FILENO` and `hidden` is a valid `termios`.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
            return None;
        }
        Some(Self { fd, original })
    }
}

#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        // SAFETY: restores the original `termios` attributes queried from `STDIN_FILENO`.
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
        }
    }
}

#[cfg(windows)]
struct EchoGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
    original: windows_sys::Win32::System::Console::CONSOLE_MODE,
}

#[cfg(windows)]
impl EchoGuard {
    fn disable() -> Option<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            SetConsoleMode,
        };

        if !std::io::stdin().is_terminal() {
            return None;
        }
        // SAFETY: querying the standard input handle is safe.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut original: CONSOLE_MODE = 0;
        // SAFETY: `handle` is a valid console handle and `original` is writable.
        if unsafe { GetConsoleMode(handle, &mut original) } == 0 {
            return None;
        }
        // SAFETY: clears `ENABLE_ECHO_INPUT` on the console handle.
        if unsafe { SetConsoleMode(handle, original & !ENABLE_ECHO_INPUT) } == 0 {
            return None;
        }
        Some(Self { handle, original })
    }
}

#[cfg(windows)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleMode;

        // SAFETY: restores the original console mode queried from `self.handle`.
        unsafe {
            SetConsoleMode(self.handle, self.original);
        }
    }
}

#[cfg(not(any(unix, windows)))]
struct EchoGuard;

#[cfg(not(any(unix, windows)))]
impl EchoGuard {
    fn disable() -> Option<Self> {
        None
    }
}

fn read_masked_line(prompt: &str) -> std::io::Result<String> {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let guard = EchoGuard::disable();
    let mut answer = String::new();
    let res = std::io::stdin().read_line(&mut answer);
    let was_suppressed = guard.is_some();
    drop(guard);
    if was_suppressed {
        println!();
    }
    res.map(|_| answer)
}

fn locked_exit_code(
    status: deepwork_core::client::Result<deepwork_core::protocol::Status>,
    now: f64,
) -> i32 {
    match status {
        Ok(s) => {
            let locked = s.frozen_until > now || s.blocks.iter().any(|b| b.locked);
            if locked { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("deepworkctl: {e}");
            2
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let client = Client::default();
    let fail = |e: &dyn std::fmt::Display| -> ! {
        eprintln!("deepworkctl: {e}");
        std::process::exit(1)
    };
    let status = || client.status().unwrap_or_else(|e| fail(&e));
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match argv.as_slice() {
        ["status"] | [] => {
            let s = status();
            let t = now();
            if s.frozen_until > t {
                println!("❄  Frozen for {}", format_duration(s.frozen_until - t));
            }
            if s.blocks.is_empty() {
                println!("No blocks yet. Open DeepWork or use “deepworkctl add” to create one.");
            }
            for b in &s.blocks {
                println!("{}", format_status_line(b, t));
            }
        }
        ["start", rest @ ..] => {
            let (key, m, yes) = parse_start(rest).unwrap_or_else(|e| fail(&e));
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|e| fail(&e));
            if b.config.lock.is_strict() && !yes {
                let stdin = std::io::stdin();
                let mut reader = stdin.lock();
                let mut stdout = std::io::stdout();
                let confirmed = confirm_strict_start(b, m, now(), &mut reader, &mut stdout)
                    .unwrap_or_else(|e| fail(&e));
                if !confirmed {
                    eprintln!("Cancelled.");
                    std::process::exit(1);
                }
            }
            client.start_block(&b.id, m).unwrap_or_else(|e| fail(&e));
            let after_status = status();
            let after = after_status.blocks.iter().find(|x| x.id == b.id);
            let t = if after_status.now > 0.0 {
                after_status.now
            } else {
                now()
            };
            println!("{}", format_start_message(b, after, m, t));
        }
        ["stop", key] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|e| fail(&e));
            match client.stop_block(&b.id) {
                Ok(()) => println!("Stopped “{}”", b.config.name),
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    message,
                }) => {
                    report_cooldown(&client, &b.id, key, "stop", &message);
                    std::process::exit(1);
                }
                Err(e) => fail(&e),
            }
        }
        ["unlock", key] | ["unlock", key, "session"] | ["unlock", key, "settings"] => {
            let scope = if args.get(2).map(String::as_str) == Some("settings") {
                UnlockScope::Settings
            } else {
                UnlockScope::Session
            };
            let s = status();
            let t = now();
            let b = find(&s.blocks, key).unwrap_or_else(|e| fail(&e));
            if b.config.lock == LockKind::Cooldown {
                if b.cooldown_claim_until > t {
                    client.unlock(&b.id, "", scope).unwrap_or_else(|e| fail(&e));
                    println!("Unlocked “{}”", b.config.name);
                } else if b.cooldown_unlock_at > t {
                    println!(
                        "Cooldown unlock for “{}” is counting down ({} left, ready at {}).\n\
                         Blocking stays active until you confirm during the claim window.\n\
                         Run “deepworkctl cancel-unlock {}” to abort.",
                        b.config.name,
                        format_duration(b.cooldown_unlock_at - t),
                        format_time(b.cooldown_unlock_at),
                        key,
                    );
                } else {
                    let unlock_at = client
                        .request_cooldown_unlock(&b.id)
                        .unwrap_or_else(|e| fail(&e));
                    println!(
                        "Cooldown unlock requested for “{}”.\n\
                         Blocking stays active until {}. Run “deepworkctl unlock {}” during the \
                         5-minute claim window to confirm, or “deepworkctl cancel-unlock {}” to abort.",
                        b.config.name,
                        format_time(unlock_at),
                        key,
                        key,
                    );
                }
            } else {
                let text = client
                    .unlock_challenge(&b.id, scope)
                    .unwrap_or_else(|e| fail(&e));
                let answer = match unlock_prompt(b, &text) {
                    UnlockPrompt::Masked(prompt) => {
                        read_masked_line(&prompt).unwrap_or_else(|e| fail(&e))
                    }
                    UnlockPrompt::Visible(prompt) => {
                        println!("{prompt}");
                        let mut answer = String::new();
                        std::io::stdin()
                            .read_line(&mut answer)
                            .unwrap_or_else(|e| fail(&e));
                        answer
                    }
                };
                client
                    .unlock(&b.id, answer.trim_end_matches(['\r', '\n']), scope)
                    .unwrap_or_else(|e| fail(&e));
                println!("Unlocked “{}”", b.config.name);
            }
        }
        ["cancel-unlock", key] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|e| fail(&e));
            client
                .cancel_cooldown_unlock(&b.id)
                .unwrap_or_else(|e| fail(&e));
            println!("Cancelled pending cooldown unlock for “{}”", b.config.name);
        }
        ["lists"] => {
            for l in lists::LISTS {
                println!(
                    "list:{:<12} {:<26} {} sites, {} apps",
                    l.id,
                    l.name,
                    l.websites.len(),
                    l.apps.len()
                );
            }
        }
        ["add", name, rest @ ..] => {
            let cfg = parse_add(name, rest).unwrap_or_else(|e| fail(&e));
            #[cfg(target_os = "linux")]
            if cfg.app_mode == AppMode::Allow {
                for app in &cfg.apps {
                    if let Err(e) = deepwork_core::model::verify_linux_allow_path(app) {
                        fail(&format!("only:{app}: {e}"));
                    }
                }
            }
            let id = client.create_block(cfg, None).unwrap_or_else(|e| fail(&e));
            // Refer to it by name when that is unambiguous and easy to type.
            let same = status()
                .blocks
                .iter()
                .filter(|b| b.config.name.eq_ignore_ascii_case(name))
                .count();
            let key = if same == 1 && !name.contains(char::is_whitespace) {
                name.to_string()
            } else {
                id.clone()
            };
            println!("Created “{name}” [{id}]. Start it with: deepworkctl start {key} <minutes>");
        }
        ["delete", key] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|e| fail(&e));
            match client.delete_block(&b.id) {
                Ok(()) => println!("Deleted “{}”", b.config.name),
                Err(ClientError::Refused {
                    code: Some(ErrorCode::Cooldown),
                    message,
                }) => {
                    report_cooldown(&client, &b.id, key, "delete", &message);
                    std::process::exit(1);
                }
                Err(e) => fail(&e),
            }
        }
        ["freeze", mins] => {
            let m: u32 = mins
                .parse()
                .unwrap_or_else(|_| fail(&"minutes must be a number"));
            client.freeze(m).unwrap_or_else(|e| fail(&e));
            println!("Freezing for {}", format_duration(m as f64 * 60.0));
        }
        ["export", rest @ ..] => {
            let parsed = parse_export_args(rest).unwrap_or_else(|e| fail(&e));
            let bundle = client
                .export_config(parsed.include_stats)
                .unwrap_or_else(|e| fail(&e));
            let json = serde_json::to_string_pretty(&bundle)
                .unwrap_or_else(|e| fail(&format!("cannot serialize backup: {e}")));
            match parsed.output.as_deref() {
                None | Some("-") => {
                    let mut out = std::io::stdout().lock();
                    writeln!(out, "{json}")
                        .unwrap_or_else(|e| fail(&format!("cannot write stdout: {e}")));
                }
                Some(path) => {
                    std::fs::write(path, format!("{json}\n"))
                        .unwrap_or_else(|e| fail(&format!("cannot write {path}: {e}")));
                    println!(
                        "Exported {} blocks{} to {path}",
                        bundle.blocks.len(),
                        if bundle.stats.is_some() {
                            " and statistics"
                        } else {
                            ""
                        }
                    );
                }
            }
        }
        ["import", rest @ ..] => {
            let parsed = parse_import_args(rest).unwrap_or_else(|e| fail(&e));
            let bundle = if parsed.input == "-" {
                read_bounded_bundle(std::io::stdin().lock())
            } else {
                let file = std::fs::File::open(&parsed.input)
                    .unwrap_or_else(|e| fail(&format!("cannot open {}: {e}", parsed.input)));
                read_bounded_bundle(file)
            }
            .unwrap_or_else(|e| fail(&e));
            let report = client
                .import_config(bundle, parsed.mode, parsed.include_stats)
                .unwrap_or_else(|e| fail(&e));
            println!("{}", format_import_summary(&report));
            for w in &report.warnings {
                eprintln!("warning: {w}");
            }
        }
        ["--version"] | ["version"] => println!("deepworkctl {}", deepwork_core::VERSION),
        ["locked"] => std::process::exit(locked_exit_code(client.status(), now())),
        _ => {
            let (code, output) = usage_exit(&argv);
            match output {
                UsageOutput::Stdout => println!("{USAGE}"),
                UsageOutput::Stderr => eprintln!("{USAGE}"),
            }
            std::process::exit(code);
        }
    }
}

fn report_cooldown(client: &Client, id: &str, key: &str, cmd: &str, message: &str) {
    eprintln!("deepworkctl: {message}");
    if let Ok(s) = client.status()
        && let Some(b) = s.blocks.iter().find(|b| b.id == id)
        && b.exit_cooldown_until > 0.0
    {
        let remaining = (b.exit_cooldown_until - now()).max(0.0);
        eprintln!(
            "Exit ready at {} ({} remaining). Run `deepworkctl {cmd} {key}` again then to confirm.",
            format_time(b.exit_cooldown_until),
            format_duration(remaining)
        );
    }
}

#[cfg(test)]
mod tests;
