//! Imports website lists from files.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::english_list;
use deepwork_core::lists::{ParsedDomainList, parse_website_import_bytes};
use deepwork_core::model::{MAX_URL_PATTERNS, MAX_WEBSITES, WebsiteMode};
use gtk::gio;

use super::url_patterns::render_url_patterns;
use super::websites::{render_exceptions, render_sites};
use crate::editor::Editor;
use crate::editor::draft::BlockDraft;
use crate::util::{
    AsyncFocusGuard, ReadError, file_dialog, log_and_format_file_read_error, plural, read_file,
    spawn,
};

/// The largest file. A huge one picked by mistake mustn't use up the memory.
const MAX_BYTES: usize = 32 << 20;

/// Lets the user choose a file, and adds its websites to the block.
pub(super) fn import_sites(ed: &Rc<Editor>) {
    if ed.import.borrow().is_some() || !ed.draft.borrow().can_add_sites() {
        return;
    }
    let cancellable = gio::Cancellable::new();
    ed.import.replace(Some(cancellable.clone()));
    spawn(gio::CancellableFuture::new(import(ed.clone()), cancellable));
}

async fn import(ed: Rc<Editor>) {
    let focus = AsyncFocusGuard::capture(&ed.import_sites);
    ed.import_sites.set_sensitive(false);
    let name = "Website lists, Cold Turkey (.ctb), and LeechBlock";
    let kinds = [
        "text/plain",
        "application/json",
        "hosts*",
        "*.txt",
        "*.list",
        "*.ctb",
    ];
    let dialog = file_dialog("Import Websites", name, &kinds);
    let result = match dialog.open_future(Some(&ed.ctx.window)).await {
        Ok(file) => read(&file, MAX_BYTES).await.map(Some),
        Err(_) => Ok(None),
    };
    if let Ok(Some(parsed)) = &result {
        let done = add(&mut ed.draft.borrow_mut(), parsed.clone());
        render_sites(&ed);
        render_exceptions(&ed);
        render_url_patterns(&ed);
        ed.site_error.clear();
        ed.site_status.set(&done);
    }
    ed.import.take();
    let can_add = ed.draft.borrow().can_add_sites();
    ed.import_sites.set_sensitive(can_add);
    focus.restore_or_fallback(&widgets![ed.add_site, ed.sites_search]);
    if let Err(why) = result {
        ed.site_status.clear();
        ed.site_error.set_for(&ed.import_sites, &why);
    }
}

pub(super) async fn read(file: &gio::File, limit: usize) -> Result<ParsedDomainList, String> {
    let bytes = read_file(file, limit).await.map_err(|e| match e {
        ReadError::TooLarge(limit) => {
            let limit = limit >> 20;
            format!("Couldn't read the file: file exceeds the {limit} MiB import limit")
        }
        ReadError::Io(e) => log_and_format_file_read_error(&e),
    })?;
    let parsed = gio::spawn_blocking(move || parse_website_import_bytes(&bytes)).await;
    parsed.map_err(|_| log_and_format_file_read_error(&"worker exited unexpectedly"))
}

/// Adds what's allowed to the block. Returns what to say about it.
pub(super) fn add(draft: &mut BlockDraft, parsed: ParsedDomainList) -> String {
    let locked = "cannot add exceptions while locked";
    let unwanted = if draft.config.website_mode != WebsiteMode::Block {
        Some("allow-only mode does not use exceptions")
    } else {
        (!draft.can_add_exceptions()).then_some(locked)
    };
    let sites = draft.import_unique_sites(parsed.domains);
    let patterns = draft.import_unique_url_patterns(parsed.url_patterns);
    let mut ignored = vec![];
    let mut exceptions = (0, 0);
    match unwanted {
        None => exceptions = draft.import_unique_exceptions(parsed.exceptions),
        Some(why) => ignored.push((parsed.exceptions.len(), why)),
    }
    let mut pattern_exceptions = (0, 0);
    if draft.can_add_url_pattern_exceptions() {
        pattern_exceptions =
            draft.import_unique_url_pattern_exceptions(parsed.url_pattern_exceptions);
    } else {
        ignored.push((parsed.url_pattern_exceptions.len(), locked));
    }
    ignored.retain(|(count, _)| *count > 0);

    let some = |n: usize, one: &str, many: &str| (n > 0).then(|| plural(n, one, many));
    let list =
        |parts: [Option<String>; 3]| english_list(&parts.into_iter().flatten().collect::<Vec<_>>());
    let all_exceptions = exceptions.0 + pattern_exceptions.0;
    let says_sites = sites.0 > 0 || patterns.0 == 0 || all_exceptions > 0;
    let mut text = "Imported ".to_string();
    text += &list([
        says_sites.then(|| plural(sites.0, "website", "websites")),
        some(patterns.0, "URL pattern", "URL patterns"),
        some(all_exceptions, "exception", "exceptions"),
    ]);
    let (over, patterns_over) = (sites.1 + exceptions.1, patterns.1 + pattern_exceptions.1);
    if over > 0 {
        text += &format!(", {over} over the limit of {MAX_WEBSITES}");
    }
    if patterns_over > 0 {
        text += &format!(", {patterns_over} URL patterns over the limit of {MAX_URL_PATTERNS}");
    }
    if let Some((_, why)) = ignored.first() {
        let count = ignored.iter().map(|(count, _)| count).sum();
        text += &format!(
            ", ignored {} ({why})",
            plural(count, "exception", "exceptions")
        );
    }
    if let Some(lines) = some(parsed.skipped, "line", "lines") {
        text += &format!(", skipped {lines}");
    }
    text += match sites.0 + patterns.0 + all_exceptions {
        0 => ".",
        _ => ". Save to apply.",
    };
    let others = list([
        some(
            parsed.ignored_window_titles,
            "window title",
            "window titles",
        ),
        some(parsed.ignored_apps, "app", "apps"),
        some(parsed.ignored_usage_limits, "usage limit", "usage limits"),
    ]);
    if !others.is_empty() {
        text += &format!(" {others} can be imported via Settings backup import.");
    }
    text
}
