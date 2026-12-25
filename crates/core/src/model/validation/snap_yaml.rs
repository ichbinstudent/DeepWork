use std::collections::HashMap;

use super::linux_allow::is_inner_path;

fn unquote(text: &str) -> &str {
    let text = text.trim();
    let quoted = |quote| text.strip_prefix(quote)?.strip_suffix(quote);
    quoted('\'').or_else(|| quoted('"')).unwrap_or(text)
}

/// The programs of a snap that a command starts.
fn programs(command: &str) -> impl Iterator<Item = &str> {
    unquote(command)
        .split_whitespace()
        .enumerate()
        .filter_map(|(i, word)| {
            let word = unquote(word);
            let own = word
                .strip_prefix("$SNAP/")
                .or_else(|| word.strip_prefix("${SNAP}/"));
            let path = own.or_else(|| (i == 0).then(|| word.trim_start_matches('/')))?;
            is_inner_path(path).then_some(path)
        })
}

/// The name of a snap and the programs of its apps, from its `snap.yaml`.
pub fn parse_snap_yaml(text: &str) -> (Option<&str>, HashMap<&str, Vec<&str>>) {
    let mut name = None;
    let mut apps: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut in_apps = false;
    // How far apps and the entries of a `command-chain` are indented.
    let (mut app_indent, mut chain_indent) = (None, None);
    let mut app = None;
    for line in text.lines() {
        let entry = line.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        let (key, value) = entry.split_once(':').unwrap_or((entry, "-"));
        let (key, value) = (unquote(key), unquote(value));
        if indent == 0 {
            in_apps = key == "apps" && (value.is_empty() || value.starts_with('#'));
            if key == "name" && !value.is_empty() {
                name = Some(value);
            }
            (app_indent, chain_indent, app) = (None, None, None);
            continue;
        }
        let app_indent = *app_indent.get_or_insert(indent);
        in_apps &= indent >= app_indent;
        if !in_apps {
            continue;
        }
        if indent == app_indent {
            chain_indent = None;
            if entry.contains(':') {
                app = Some(key).filter(|key| !key.is_empty());
                app.map(|app| apps.entry(app).or_default());
            }
            continue;
        }
        let Some(programs_of_app) = app.and_then(|app| apps.get_mut(app)) else {
            continue;
        };
        let in_chain = chain_indent.is_some_and(|chain| indent >= chain);
        if let Some(command) = entry.strip_prefix('-').filter(|_| in_chain) {
            programs_of_app.extend(programs(command));
            continue;
        }
        chain_indent = (key == "command-chain").then_some(indent);
        if key == "command" {
            programs_of_app.extend(programs(value));
        }
    }
    (name, apps)
}
