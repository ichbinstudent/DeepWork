//! Lists of one's own (`deepworkctl list ...`).

use std::collections::HashSet;

use deepwork_core::lists::{
    MAX_REMOTE_LIST_BYTES, RemoteListFetch, fetch_remote_domain_list, parse_domain_list,
    read_bounded, validate_remote_list_url,
};
use deepwork_core::model::{CustomList, ExitCooldownAction};
use deepwork_core::now;
use deepwork_core::protocol::ErrorCode;

use crate::CliExit;
use crate::args::{Args, website_rule, wrong_arguments};
use crate::commands::{Cli, Done, say};
use crate::format::{find, shell_quote, websites};

const URL: (&str, &str) = ("--url", "an https:// URL");
const FILE: (&str, &str) = ("--file", "a file path (or - for stdin)");
const MERGE: (&str, &str) = ("--merge", "");

fn url<'a>(args: &Args<'a>) -> Result<Option<&'a str>, String> {
    let url = args.value("--url");
    url.map(validate_remote_list_url).transpose()?;
    Ok(url)
}

fn list_name(name: &str) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("custom list name cannot be empty".into());
    }
    Ok(name.to_string())
}

fn rules(rules: &[&str]) -> Result<Vec<String>, String> {
    rules.iter().map(|rule| website_rule(rule)).collect()
}

/// Adds the websites that a list doesn't have yet.
fn add(list: &mut CustomList, websites: Vec<String>) {
    let mut known: HashSet<String> = list.websites.iter().cloned().collect();
    let new = websites
        .into_iter()
        .filter(|site| known.insert(site.clone()));
    list.websites.extend(new);
}

fn skipped_note(skipped: usize) -> String {
    match skipped {
        0 => String::new(),
        n => format!("{n} lines skipped"),
    }
}

impl Cli<'_> {
    pub(crate) fn list(&mut self, rest: &[&str]) -> Done {
        match rest {
            [] | ["ls"] => self.lists(),
            ["create", rest @ ..] => self.create_list(rest),
            ["edit", rest @ ..] => self.edit_list(rest),
            ["delete", key] => self.delete_list(key),
            ["refresh", rest @ ..] => self.refresh_list(rest),
            _ => Err(wrong_arguments("list").into()),
        }
    }

    fn custom_list(&self, key: &str) -> Result<CustomList, CliExit> {
        let lists = self.client.status()?.custom_lists;
        let id = key.strip_prefix("list:").unwrap_or(key);
        Ok(find(&lists, "custom list", id, key, |l| (&l.id, &l.name))?.clone())
    }

    /// The websites in a file, and how many of its lines aren't any.
    fn read_list(&mut self, path: &str) -> Result<(Vec<String>, usize), CliExit> {
        let text = if path == "-" {
            read_bounded(&mut *self.input, MAX_REMOTE_LIST_BYTES)?
        } else {
            let file = std::fs::File::open(path);
            let file = file.map_err(|e| format!("cannot open {path}: {e}"))?;
            read_bounded(file, MAX_REMOTE_LIST_BYTES)?
        };
        Ok(parse_domain_list(&String::from_utf8_lossy(&text)))
    }

    fn create_list(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("list", rest, &[URL, FILE])?;
        let Some((name, domains)) = args.rest.split_first() else {
            return Err(wrong_arguments("list").into());
        };
        let url = url(&args)?;
        let mut list = CustomList {
            id: String::new(),
            name: list_name(name)?,
            websites: vec![],
            source_url: url.map(Into::into),
            last_refreshed: None,
        };
        let mut skipped = 0;
        if let Some(path) = args.value("--file") {
            let (websites, not_websites) = self.read_list(path)?;
            skipped += not_websites;
            add(&mut list, websites);
        }
        if let Some(url) = url {
            let fetched = fetch_remote_domain_list(url)?;
            skipped += fetched.skipped;
            add(&mut list, fetched.domains);
            list.last_refreshed = Some(now());
        }
        add(&mut list, rules(domains)?);
        let count = websites(list.websites.len());
        let id = self.client.create_custom_list(list)?;
        let mut note = skipped_note(skipped);
        if !note.is_empty() {
            note = format!(" ({note})");
        }
        say!(
            self,
            "Created custom list “{name}” [{id}] with {count}{note}. Use it in a new block with: \
             deepworkctl add <name> list:{id}"
        )
    }

    fn edit_list(&mut self, rest: &[&str]) -> Done {
        let flags = [
            URL,
            FILE,
            MERGE,
            ("--name", "a list name"),
            ("--clear-url", ""),
            ("--add", "a domain"),
            ("--remove", "a domain"),
        ];
        let args = Args::new("list", rest, &flags)?;
        let [key] = args.exactly()?;
        let (url, clear_url) = (url(&args)?, args.has("--clear-url"));
        if url.is_some() && clear_url {
            Err("--url and --clear-url cannot be used together")?;
        }
        if flags
            .iter()
            .all(|flag| flag.0 == "--merge" || !args.has(flag.0))
        {
            Err(
                "specify at least one change: --name, --url, --clear-url, --file, --add, or --remove",
            )?;
        }
        let name = args.value("--name").map(list_name).transpose()?;
        let mut list = self.custom_list(key)?;
        if let Some(name) = name {
            list.name = name;
        }
        if clear_url {
            (list.source_url, list.last_refreshed) = (None, None);
        } else if let Some(url) = url {
            list.source_url = Some(url.to_string());
        }
        if let Some(path) = args.value("--file") {
            list.websites = self.read_list(path)?.0;
        }
        add(&mut list, rules(&args.values("--add"))?);
        let removed = rules(&args.values("--remove"))?;
        list.websites.retain(|site| !removed.contains(site));

        let (name, id, count) = (&list.name, &list.id, websites(list.websites.len()));
        let done = format!("Updated custom list “{name}” [{id}] ({count})");
        let retry = format!("edit {} ...", shell_quote(key));
        self.update_list(list, args.has("--merge"), &retry)?;
        self.say(done)
    }

    fn delete_list(&mut self, key: &str) -> Done {
        let CustomList { id, name, .. } = self.custom_list(key)?;
        let retry = format!("delete {}", shell_quote(key));
        let result = self.client.delete_custom_list(&id);
        result.map_err(|error| self.list_refused(error, &id, &retry))?;
        say!(self, "Deleted custom list “{name}” [{id}]")
    }

    fn refresh_list(&mut self, rest: &[&str]) -> Done {
        let args = Args::new("list", rest, &[URL, MERGE])?;
        let [key] = args.exactly()?;
        let given = url(&args)?;
        let list = self.custom_list(key)?;
        let (id, name) = (&list.id, &list.name);
        let Some(url) = given.or(list.source_url.as_deref()) else {
            return Err(
                format!("custom list “{name}” has no source URL (pass --url <https-url>)").into(),
            );
        };
        let RemoteListFetch {
            domains, skipped, ..
        } = fetch_remote_domain_list(url)?;
        let mut done = format!(
            "Refreshed “{name}” [{id}] from {url}: {}",
            websites(domains.len())
        );
        if skipped > 0 {
            done += &format!(", {}", skipped_note(skipped));
        }
        let merge = args.has("--merge");
        if merge {
            done += " (merged)";
        }
        let list = CustomList {
            websites: domains,
            source_url: Some(url.to_string()),
            last_refreshed: Some(now()),
            ..list.clone()
        };
        let retry = format!("refresh {}", shell_quote(key));
        self.update_list(list, merge, &retry)?;
        self.say(done)
    }

    fn update_list(&mut self, list: CustomList, merge: bool, retry: &str) -> Done {
        let id = list.id.clone();
        let Err(error) = self.client.update_custom_list(&id, list, merge) else {
            return Ok(());
        };
        let waits = matches!(error.code(), Some(ErrorCode::Cooldown | ErrorCode::Locked));
        let mut exit = self.list_refused(error, &id, retry);
        if waits
            && !merge
            && let Some(message) = &mut exit.message
        {
            *message +=
                "\nTip: re-run with --merge to add new websites without removing existing ones.";
        }
        Err(exit)
    }

    /// How a command ends that the service refused because of blocks with this list.
    fn list_refused(
        &self,
        error: deepwork_core::client::ClientError,
        id: &str,
        retry: &str,
    ) -> CliExit {
        self.refused(error, &format!("deepworkctl list {retry}"), |b| {
            let action = b.exit_cooldown_action;
            b.config.lists.iter().any(|list| list == id)
                && action.is_none_or(|action| action == ExitCooldownAction::Update)
        })
    }
}
