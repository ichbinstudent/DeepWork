//! Custom list CLI parsing and command handlers (`deepworkctl list ...`).

use std::collections::BTreeSet;

use deepwork_core::client::{Client, ClientError};
use deepwork_core::lists::{
    MAX_REMOTE_LIST_BYTES, fetch_remote_domain_list, parse_domain_list, read_bounded,
    validate_remote_list_url,
};
use deepwork_core::model::{CustomList, ExitCooldownAction, normalize_website_rule};
use deepwork_core::protocol::{BlockStatus, ErrorCode};
use deepwork_core::{format_duration, format_time, now};

use crate::CliExit;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ListCmd<'a> {
    Show,
    Create {
        name: &'a str,
        url: Option<&'a str>,
        file: Option<&'a str>,
        domains: Vec<&'a str>,
    },
    Edit {
        key: &'a str,
        name: Option<&'a str>,
        url: Option<&'a str>,
        clear_url: bool,
        file: Option<&'a str>,
        add: Vec<&'a str>,
        remove: Vec<&'a str>,
        merge_only: bool,
    },
    Delete {
        key: &'a str,
    },
    Refresh {
        key: &'a str,
        url: Option<&'a str>,
        merge_only: bool,
    },
}

pub(crate) fn parse_list_cmd<'a>(rest: &[&'a str]) -> Result<ListCmd<'a>, String> {
    match rest {
        [] | ["ls"] => Ok(ListCmd::Show),
        ["create", name, args @ ..] => parse_list_create(name, args),
        ["edit", key, args @ ..] => parse_list_edit(key, args),
        ["delete", key] => Ok(ListCmd::Delete { key }),
        ["refresh", key, args @ ..] => parse_list_refresh(key, args),
        _ => Err(
            "usage: deepworkctl list <create|edit|delete|refresh> ... (see: deepworkctl --help)"
                .into(),
        ),
    }
}

fn parse_list_create<'a>(name: &'a str, args: &[&'a str]) -> Result<ListCmd<'a>, String> {
    if name.trim().is_empty() {
        return Err("custom list name cannot be empty".into());
    }
    let mut url = None;
    let mut file = None;
    let mut domains = Vec::new();
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--url" => {
                let u = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--url requires an https:// URL".to_string())?;
                validate_remote_list_url(u)?;
                url = Some(u);
            }
            "--file" => {
                let f = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--file requires a file path (or - for stdin)".to_string())?;
                file = Some(f);
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag for `list create`: {other}"));
            }
            domain => domains.push(domain),
        }
    }
    Ok(ListCmd::Create {
        name,
        url,
        file,
        domains,
    })
}

fn parse_list_edit<'a>(key: &'a str, args: &[&'a str]) -> Result<ListCmd<'a>, String> {
    let mut name = None;
    let mut url = None;
    let mut clear_url = false;
    let mut file = None;
    let mut add = Vec::new();
    let mut remove = Vec::new();
    let mut merge_only = false;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--name" => {
                let n = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--name requires a list name".to_string())?;
                if n.trim().is_empty() {
                    return Err("custom list name cannot be empty".into());
                }
                name = Some(n);
            }
            "--url" => {
                if clear_url {
                    return Err("--url and --clear-url cannot be used together".into());
                }
                let u = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--url requires an https:// URL".to_string())?;
                validate_remote_list_url(u)?;
                url = Some(u);
            }
            "--clear-url" => {
                if url.is_some() {
                    return Err("--url and --clear-url cannot be used together".into());
                }
                clear_url = true;
            }
            "--file" => {
                let f = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--file requires a file path (or - for stdin)".to_string())?;
                file = Some(f);
            }
            "--add" => {
                let d = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--add requires a domain".to_string())?;
                add.push(d);
            }
            "--remove" => {
                let d = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--remove requires a domain".to_string())?;
                remove.push(d);
            }
            "--merge" => {
                merge_only = true;
            }
            other => {
                return Err(format!("unknown argument for `list edit`: {other}"));
            }
        }
    }
    if name.is_none()
        && url.is_none()
        && !clear_url
        && file.is_none()
        && add.is_empty()
        && remove.is_empty()
    {
        return Err(
            "specify at least one change: --name, --url, --clear-url, --file, --add, or --remove"
                .into(),
        );
    }
    Ok(ListCmd::Edit {
        key,
        name,
        url,
        clear_url,
        file,
        add,
        remove,
        merge_only,
    })
}

fn parse_list_refresh<'a>(key: &'a str, args: &[&'a str]) -> Result<ListCmd<'a>, String> {
    let mut url = None;
    let mut merge_only = false;
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--url" => {
                let u = it
                    .next()
                    .copied()
                    .ok_or_else(|| "--url requires an https:// URL".to_string())?;
                validate_remote_list_url(u)?;
                url = Some(u);
            }
            "--merge" => {
                merge_only = true;
            }
            other => {
                return Err(format!("unknown argument for `list refresh`: {other}"));
            }
        }
    }
    Ok(ListCmd::Refresh {
        key,
        url,
        merge_only,
    })
}

pub(crate) fn find_custom_list<'a>(
    lists: &'a [CustomList],
    key: &str,
) -> Result<&'a CustomList, String> {
    let normalized_key = key.strip_prefix("list:").unwrap_or(key);
    if let Some(l) = lists.iter().find(|l| l.id == normalized_key) {
        return Ok(l);
    }
    let matches: Vec<&CustomList> = lists
        .iter()
        .filter(|l| l.name.eq_ignore_ascii_case(normalized_key))
        .collect();
    match matches.as_slice() {
        [] => Err(format!("no such custom list “{key}”")),
        [one] => Ok(one),
        many => {
            let ids = many
                .iter()
                .map(|l| l.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "multiple custom lists match “{key}” (IDs: {ids}); specify a list ID instead"
            ))
        }
    }
}

fn read_domains_from_file(path: &str) -> Result<(Vec<String>, usize), String> {
    let bytes = if path == "-" {
        read_bounded(std::io::stdin().lock(), MAX_REMOTE_LIST_BYTES)?
    } else {
        let f = std::fs::File::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
        read_bounded(f, MAX_REMOTE_LIST_BYTES)?
    };
    let text = String::from_utf8_lossy(&bytes);
    Ok(parse_domain_list(&text))
}

pub(crate) fn print_custom_lists(custom_lists: &[CustomList]) {
    if custom_lists.is_empty() {
        return;
    }
    println!("\nCustom lists:");
    for l in custom_lists {
        let mut extra = String::new();
        if let Some(url) = &l.source_url {
            extra.push_str(&format!("  [{url}]"));
        }
        if let Some(ts) = l.last_refreshed {
            extra.push_str(&format!("  (refreshed {})", format_time(ts)));
        }
        println!(
            "list:{:<20} {:<26} {} sites{extra}",
            l.id,
            l.name,
            l.websites.len()
        );
    }
}

pub(crate) fn cmd_list(client: &Client, rest: &[&str]) -> Result<(), CliExit> {
    match parse_list_cmd(rest).map_err(CliExit::fail)? {
        ListCmd::Show => crate::commands::cmd_lists(client),
        ListCmd::Create {
            name,
            url,
            file,
            domains,
        } => cmd_list_create(client, name, url, file, &domains),
        ListCmd::Edit {
            key,
            name,
            url,
            clear_url,
            file,
            add,
            remove,
            merge_only,
        } => cmd_list_edit(
            client, key, name, url, clear_url, file, &add, &remove, merge_only,
        ),
        ListCmd::Delete { key } => cmd_list_delete(client, key),
        ListCmd::Refresh {
            key,
            url,
            merge_only,
        } => cmd_list_refresh(client, key, url, merge_only),
    }
}

fn cmd_list_create(
    client: &Client,
    name: &str,
    url: Option<&str>,
    file: Option<&str>,
    domains: &[&str],
) -> Result<(), CliExit> {
    let mut websites = Vec::new();
    let mut seen = BTreeSet::new();
    let mut last_refreshed = None;
    let mut skipped_total = 0usize;

    if let Some(path) = file {
        let (parsed, skipped) = read_domains_from_file(path).map_err(CliExit::fail)?;
        skipped_total += skipped;
        for d in parsed {
            if seen.insert(d.clone()) {
                websites.push(d);
            }
        }
    }

    if let Some(u) = url {
        let fetched = fetch_remote_domain_list(u).map_err(CliExit::fail)?;
        skipped_total += fetched.skipped;
        for d in fetched.domains {
            if seen.insert(d.clone()) {
                websites.push(d);
            }
        }
        last_refreshed = Some(now());
    }

    for raw in domains {
        let norm = normalize_website_rule(raw).map_err(|e| CliExit::fail(format!("{raw}: {e}")))?;
        if seen.insert(norm.clone()) {
            websites.push(norm);
        }
    }

    let count = websites.len();
    let list = CustomList {
        id: String::new(),
        name: name.to_string(),
        websites,
        source_url: url.map(str::to_string),
        last_refreshed,
    };
    let id = client.create_custom_list(list).map_err(CliExit::fail)?;
    let skip_note = if skipped_total > 0 {
        format!(" ({skipped_total} lines skipped)")
    } else {
        String::new()
    };
    println!(
        "Created custom list “{name}” [{id}] with {count} sites{skip_note}. Attach with: deepworkctl add <block> list:{id}"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_list_edit(
    client: &Client,
    key: &str,
    name: Option<&str>,
    url: Option<&str>,
    clear_url: bool,
    file: Option<&str>,
    add: &[&str],
    remove: &[&str],
    merge_only: bool,
) -> Result<(), CliExit> {
    let status = client.status().map_err(CliExit::fail)?;
    let existing = find_custom_list(&status.custom_lists, key).map_err(CliExit::fail)?;
    let mut updated = existing.clone();

    if let Some(n) = name {
        updated.name = n.to_string();
    }
    if clear_url {
        updated.source_url = None;
        updated.last_refreshed = None;
    } else if let Some(u) = url {
        updated.source_url = Some(u.to_string());
    }
    if let Some(path) = file {
        let (parsed, _) = read_domains_from_file(path).map_err(CliExit::fail)?;
        updated.websites = parsed;
    }
    if !add.is_empty() {
        let mut seen: BTreeSet<String> = updated.websites.iter().cloned().collect();
        for raw in add {
            let norm =
                normalize_website_rule(raw).map_err(|e| CliExit::fail(format!("{raw}: {e}")))?;
            if seen.insert(norm.clone()) {
                updated.websites.push(norm);
            }
        }
    }
    if !remove.is_empty() {
        let mut to_remove = BTreeSet::new();
        for raw in remove {
            let norm =
                normalize_website_rule(raw).map_err(|e| CliExit::fail(format!("{raw}: {e}")))?;
            to_remove.insert(norm);
        }
        updated.websites.retain(|w| !to_remove.contains(w));
    }

    let id = existing.id.clone();
    let display_name = updated.name.clone();
    let count = updated.websites.len();
    let retry_cmd = format!("deepworkctl list edit {key} ...");
    match client.update_custom_list(&id, updated, merge_only) {
        Ok(()) => {
            println!("Updated custom list “{display_name}” [{id}] ({count} sites)");
            Ok(())
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            report_list_cooldown(client, &id, &retry_cmd, &message, !merge_only);
            Err(CliExit::silent(1))
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Locked),
            message,
        }) if !merge_only => Err(CliExit::fail(format!(
            "{message}\nTip: re-run with --merge to add new websites without removing existing ones."
        ))),
        Err(e) => Err(CliExit::fail(e)),
    }
}

fn cmd_list_delete(client: &Client, key: &str) -> Result<(), CliExit> {
    let status = client.status().map_err(CliExit::fail)?;
    let existing = find_custom_list(&status.custom_lists, key).map_err(CliExit::fail)?;
    match client.delete_custom_list(&existing.id) {
        Ok(()) => {
            println!("Deleted custom list “{}” [{}]", existing.name, existing.id);
            Ok(())
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            let retry_cmd = format!("deepworkctl list delete {key}");
            report_list_cooldown(client, &existing.id, &retry_cmd, &message, false);
            Err(CliExit::silent(1))
        }
        Err(e) => Err(CliExit::fail(e)),
    }
}

fn cmd_list_refresh(
    client: &Client,
    key: &str,
    url_override: Option<&str>,
    merge_only: bool,
) -> Result<(), CliExit> {
    let status = client.status().map_err(CliExit::fail)?;
    let existing = find_custom_list(&status.custom_lists, key).map_err(CliExit::fail)?;
    let url = url_override
        .or(existing.source_url.as_deref())
        .ok_or_else(|| {
            CliExit::fail(format!(
                "custom list “{}” has no source URL (pass --url <https-url>)",
                existing.name
            ))
        })?;
    let fetched = fetch_remote_domain_list(url).map_err(CliExit::fail)?;
    let fetched_count = fetched.domains.len();
    let skipped = fetched.skipped;
    let updated = CustomList {
        id: existing.id.clone(),
        name: existing.name.clone(),
        websites: fetched.domains,
        source_url: Some(url.to_string()),
        last_refreshed: Some(now()),
    };
    submit_list_refresh(
        client,
        key,
        existing,
        updated,
        url,
        fetched_count,
        skipped,
        merge_only,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn submit_list_refresh(
    client: &Client,
    key: &str,
    existing: &CustomList,
    updated: CustomList,
    url: &str,
    fetched_count: usize,
    skipped: usize,
    merge_only: bool,
) -> Result<(), CliExit> {
    match client.update_custom_list(&existing.id, updated, merge_only) {
        Ok(()) => {
            let skip_note = if skipped > 0 {
                format!(", {skipped} lines skipped")
            } else {
                String::new()
            };
            let mode_note = if merge_only { " (merged)" } else { "" };
            println!(
                "Refreshed “{}” [{}] from {url}: {fetched_count} sites{skip_note}{mode_note}",
                existing.name, existing.id
            );
            Ok(())
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Cooldown),
            message,
        }) => {
            let retry_cmd = format!("deepworkctl list refresh {key}");
            report_list_cooldown(client, &existing.id, &retry_cmd, &message, !merge_only);
            Err(CliExit::silent(1))
        }
        Err(ClientError::Refused {
            code: Some(ErrorCode::Locked),
            message,
        }) if !merge_only => Err(CliExit::fail(format!(
            "{message}\nTip: re-run with --merge to add new websites without removing existing ones."
        ))),
        Err(e) => Err(CliExit::fail(e)),
    }
}

pub(crate) fn format_list_cooldown_lines(
    blocks: &[BlockStatus],
    list_id: &str,
    retry_cmd: &str,
    message: &str,
    merge_tip: bool,
    current_time: f64,
) -> Vec<String> {
    let mut lines = vec![format!("deepworkctl: {message}")];
    let ready_at = blocks
        .iter()
        .filter(|b| {
            b.config.lists.iter().any(|l| l == list_id)
                && b.exit_cooldown_until > 0.0
                && b.exit_cooldown_action
                    .is_none_or(|a| a == ExitCooldownAction::Update)
        })
        .map(|b| b.exit_cooldown_until)
        .fold(0.0_f64, f64::max);
    if ready_at > 0.0 {
        let remaining = (ready_at - current_time).max(0.0);
        lines.push(format!(
            "Exit ready at {} ({} remaining). Run `{retry_cmd}` again then to confirm.",
            format_time(ready_at),
            format_duration(remaining)
        ));
    }
    if merge_tip {
        lines.push(
            "Tip: re-run with --merge to add new websites without removing existing ones."
                .to_string(),
        );
    }
    lines
}

fn report_list_cooldown(
    client: &Client,
    list_id: &str,
    retry_cmd: &str,
    message: &str,
    merge_tip: bool,
) {
    let blocks = client.status().map(|s| s.blocks).unwrap_or_default();
    for line in format_list_cooldown_lines(&blocks, list_id, retry_cmd, message, merge_tip, now()) {
        eprintln!("{line}");
    }
}
