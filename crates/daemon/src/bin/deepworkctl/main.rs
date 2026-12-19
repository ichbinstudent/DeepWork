//! Command-line control for DeepWork.

use std::io::{BufRead, Write};

use deepwork_core::client::{Client, ClientError};
use deepwork_core::lists;
use deepwork_core::model::{
    AppMode, BlockConfig, LockKind, MAX_COOLDOWN_MINUTES, MIN_COOLDOWN_MINUTES, normalize_app_rule,
    normalize_domain,
};
use deepwork_core::protocol::{BlockStatus, ErrorCode};
use deepwork_core::{format_duration, format_time, now};

const USAGE: &str = "usage: deepworkctl <command>

  status                 show blocks and what's running
  start <block> <min> [--yes]
                         start a block for <min> minutes (--yes skips Strict/Hardcore prompt)
  stop <block>           stop a block (unlocked active blocks require a cooldown;
                         Strict/Hardcore blocks can be undone within 60s)
  unlock <block>         unlock a block with a random-text or cooldown lock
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

fn find<'a>(blocks: &'a [BlockStatus], key: &str) -> Option<&'a BlockStatus> {
    blocks.iter().find(|b| b.id == key).or_else(|| {
        blocks
            .iter()
            .find(|b| b.config.name.eq_ignore_ascii_case(key))
    })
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
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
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
                let mut state = if b.on_break {
                    "on break".to_string()
                } else if let Some(end) = b.window_end.filter(|_| b.active) {
                    format!("active, {} left", format_duration(end - t))
                } else {
                    "off".to_string()
                };
                if b.undo_grace_until > t {
                    state.push_str(&format!(
                        " (undo grace: {}s)",
                        (b.undo_grace_until - t).ceil() as u64
                    ));
                } else if b.cooldown_claim_until > t {
                    state.push_str(&format!(
                        " (cooldown ready: {} to confirm)",
                        format_duration(b.cooldown_claim_until - t)
                    ));
                } else if b.cooldown_unlock_at > t {
                    state.push_str(&format!(
                        " (cooldown: {} left)",
                        format_duration(b.cooldown_unlock_at - t)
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
                println!(
                    "{} {:<24} {:<26} {sites}, {apps}{}   [{}]",
                    if b.locked { "🔒" } else { "  " },
                    b.config.name,
                    state,
                    if b.config.lists.is_empty() {
                        String::new()
                    } else {
                        format!(" (lists: {})", b.config.lists.join(", "))
                    },
                    b.id
                );
            }
        }
        ["start", rest @ ..] => {
            let (key, m, yes) = parse_start(rest).unwrap_or_else(|e| fail(&e));
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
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
            println!(
                "Started “{}” for {}",
                b.config.name,
                format_duration(m as f64 * 60.0)
            );
        }
        ["stop", key] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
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
        ["unlock", key] => {
            let s = status();
            let t = now();
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
            if b.config.lock == LockKind::Cooldown {
                if b.cooldown_claim_until > t {
                    client.unlock(&b.id, "").unwrap_or_else(|e| fail(&e));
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
                let text = client.unlock_challenge(&b.id).unwrap_or_else(|e| fail(&e));
                println!("Type this text to unlock “{}”:\n\n{text}\n", b.config.name);
                let mut answer = String::new();
                std::io::stdin()
                    .read_line(&mut answer)
                    .unwrap_or_else(|e| fail(&e));
                client
                    .unlock(&b.id, answer.trim_end_matches(['\r', '\n']))
                    .unwrap_or_else(|e| fail(&e));
                println!("Unlocked “{}”", b.config.name);
            }
        }
        ["cancel-unlock", key] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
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
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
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
        ["--version"] | ["version"] => println!("deepworkctl {}", deepwork_core::VERSION),
        ["locked"] => std::process::exit(locked_exit_code(client.status(), now())),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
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
