//! Command-line control for DeepWork.

use std::io::{Read, Write};

use deepwork_core::client::{Client, ClientError};
use deepwork_core::lists;
use deepwork_core::model::{AppMode, BlockConfig, LockKind, normalize_app_rule, normalize_domain};
use deepwork_core::protocol::{
    BlockStatus, ErrorCode, ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME,
};
use deepwork_core::{format_duration, format_time, now};

const USAGE: &str = "usage: deepworkctl <command>

  status                 show blocks and what's running
  start <block> <min>    start a block for <min> minutes
  stop <block>           stop a block (unlocked active blocks require a cooldown)
  unlock <block>         unlock a block with a random-text lock
  freeze <min>           lock the whole computer for <min> minutes
  locked                 exit 0 if locked/frozen, 1 if unlocked, 2 on error
  lists                  show the built-in filter lists
  add <name> [--lock none|random|strict] <site|list:ID|app:NAME|only:PATH>...
                         create a block (defaults to --lock random), e.g. add Social list:social
                         reddit.com app:steam; only:PATH blocks every app except the ones named
                         so (on Linux, a canonical root-owned executable path such as
                         /usr/bin/firefox)
  delete <block>         delete a block (unlocked active blocks require a cooldown)
  export [--include-stats] [FILE|-]
                         export blocks, settings (and optionally stats) as JSON
  import [--mode merge|replace] [--include-stats] <FILE|->
                         import a JSON backup (defaults to --mode merge)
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
                Some("strict") => LockKind::Strict,
                _ => return Err("--lock takes none, random or strict".into()),
            };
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
                let state = if b.on_break {
                    "on break".to_string()
                } else if let Some(end) = b.window_end.filter(|_| b.active) {
                    format!("active, {} left", format_duration(end - t))
                } else {
                    "off".to_string()
                };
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
        ["start", key, mins] => {
            let s = status();
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
            let m: u32 = mins
                .parse()
                .unwrap_or_else(|_| fail(&"minutes must be a number"));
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
            let b = find(&s.blocks, key).unwrap_or_else(|| fail(&"no such block"));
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
