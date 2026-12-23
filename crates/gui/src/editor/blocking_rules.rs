//! Website and application controls for the block editor.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::lists;
use deepwork_core::model::{AppMode, MAX_WEBSITES, WebsiteMode, is_path_or_wildcard_rule};
use deepwork_core::protocol::{Capabilities, WebsiteAllowlistCoverage};
use gtk::{gio, glib};

use super::Editor;
use crate::a11y;
use crate::apps;
use crate::dialogs;
use crate::util::{
    AsyncFocusGuard, ReadImportError, decorative_gicon, decorative_icon, focus_listbox,
    has_focus_within, icon_button_labeled, pill, plural, present_alert_dialog_with_focus,
    read_file_bounded_async, rebuild_listbox, row_key, set_control_name, set_row_key,
};

pub(crate) const PAGE_SIZE: usize = 100;
const SEARCH_ANNOUNCE_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DomainPage<'a> {
    pub(crate) total: usize,
    pub(crate) matched: usize,
    pub(crate) visible: Vec<&'a str>,
    pub(crate) remaining: usize,
    pub(crate) filtering: bool,
}

pub(crate) fn format_count(n: usize) -> String {
    let digits = n.to_string();
    if digits.len() <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(digits.len() + (digits.len() - 1) / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn format_show_more_label(remaining: usize) -> String {
    let next = remaining.min(PAGE_SIZE);
    format!(
        "Show {} more ({} remaining)",
        format_count(next),
        format_count(remaining)
    )
}

pub(crate) fn format_show_more_announcement(
    shown: usize,
    total: usize,
    singular: &str,
    plural_noun: &str,
) -> String {
    let noun = if total == 1 { singular } else { plural_noun };
    if shown >= total {
        format!("Showing all {} {noun}", format_count(total))
    } else {
        format!(
            "Showing {} of {} {noun}",
            format_count(shown),
            format_count(total)
        )
    }
}

pub(crate) fn format_group_title(
    base: &str,
    matched: usize,
    total: usize,
    filtering: bool,
) -> String {
    if total == 0 {
        base.to_string()
    } else if filtering {
        format!(
            "{base} ({} of {})",
            format_count(matched),
            format_count(total)
        )
    } else {
        format!("{base} ({})", format_count(total))
    }
}

pub(crate) fn format_domain_search_announcement(
    matched: usize,
    total: usize,
    singular: &str,
    plural_noun: &str,
    filtering: bool,
) -> String {
    if !filtering {
        let noun = if total == 1 { singular } else { plural_noun };
        return format!("Showing all {} {noun}", format_count(total));
    }
    match matched {
        0 => format!("No matching {plural_noun} out of {}", format_count(total)),
        1 => format!("1 matching {singular} out of {}", format_count(total)),
        n => format!(
            "{} matching {plural_noun} out of {}",
            format_count(n),
            format_count(total)
        ),
    }
}

fn contains_case_insensitive(haystack: &str, lower_needle: &str) -> bool {
    if haystack.is_ascii() && lower_needle.is_ascii() {
        let hay = haystack.as_bytes();
        let needle = lower_needle.as_bytes();
        if needle.len() > hay.len() {
            return false;
        }
        hay.windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
    } else {
        haystack.to_lowercase().contains(lower_needle)
    }
}

pub(crate) fn filter_and_paginate<'a>(
    items: &'a [String],
    query: &str,
    limit: usize,
) -> DomainPage<'a> {
    let total = items.len();
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let visible: Vec<&'a str> = items.iter().rev().take(limit).map(String::as_str).collect();
        let remaining = total.saturating_sub(visible.len());
        return DomainPage {
            total,
            matched: total,
            visible,
            remaining,
            filtering: false,
        };
    }

    let needle = trimmed.to_lowercase();
    let mut matched = 0usize;
    let mut visible = Vec::with_capacity(limit.min(total));
    for item in items.iter().rev() {
        if contains_case_insensitive(item, &needle) {
            matched += 1;
            if visible.len() < limit {
                visible.push(item.as_str());
            }
        }
    }
    let remaining = matched.saturating_sub(visible.len());
    DomainPage {
        total,
        matched,
        visible,
        remaining,
        filtering: true,
    }
}

#[derive(Clone, Copy)]
enum DomainListKind {
    Sites,
    Exceptions,
}

impl DomainListKind {
    fn listbox(self, ed: &Editor) -> &gtk::ListBox {
        match self {
            Self::Sites => &ed.sites,
            Self::Exceptions => &ed.exceptions,
        }
    }

    fn group(self, ed: &Editor) -> &adw::PreferencesGroup {
        match self {
            Self::Sites => &ed.sites_group,
            Self::Exceptions => &ed.exceptions_group,
        }
    }

    fn search(self, ed: &Editor) -> &gtk::SearchEntry {
        match self {
            Self::Sites => &ed.sites_search,
            Self::Exceptions => &ed.exceptions_search,
        }
    }

    fn limit(self, ed: &Editor) -> &std::cell::Cell<usize> {
        match self {
            Self::Sites => &ed.sites_limit,
            Self::Exceptions => &ed.exceptions_limit,
        }
    }

    fn add_entry(self, ed: &Editor) -> &adw::EntryRow {
        match self {
            Self::Sites => &ed.add_site,
            Self::Exceptions => &ed.add_exception,
        }
    }

    fn debounce(self, ed: &Editor) -> &std::cell::RefCell<Option<glib::SourceId>> {
        match self {
            Self::Sites => &ed.sites_announce_debounce,
            Self::Exceptions => &ed.exceptions_announce_debounce,
        }
    }

    fn error(self, ed: &Editor) -> &crate::util::FormError {
        match self {
            Self::Sites => &ed.site_error,
            Self::Exceptions => &ed.exception_error,
        }
    }
}

fn schedule_domain_announce(ed: &Rc<Editor>, kind: DomainListKind) {
    if let Some(id) = kind.debounce(ed).borrow_mut().take() {
        id.remove();
    }
    let ed_weak = Rc::downgrade(ed);
    let id = glib::timeout_add_local_once(SEARCH_ANNOUNCE_DEBOUNCE, move || {
        let Some(ed) = ed_weak.upgrade() else {
            return;
        };
        kind.debounce(&ed).borrow_mut().take();
        let query = kind.search(&ed).text();
        let (matched, total, filtering, singular, plural_noun) = {
            let draft = ed.draft.borrow();
            let (items, singular, plural_noun) = match kind {
                DomainListKind::Sites => {
                    let (singular, plural_noun) = match draft.config.website_mode {
                        WebsiteMode::Block => ("website", "websites"),
                        WebsiteMode::Allow => ("allowed website", "allowed websites"),
                    };
                    (&draft.config.websites, singular, plural_noun)
                }
                DomainListKind::Exceptions => (
                    &draft.config.website_exceptions,
                    "website exception",
                    "website exceptions",
                ),
            };
            let page = filter_and_paginate(items, query.as_str(), 0);
            (
                page.matched,
                page.total,
                page.filtering,
                singular,
                plural_noun,
            )
        };
        if total == 0 {
            return;
        }
        let msg =
            format_domain_search_announcement(matched, total, singular, plural_noun, filtering);
        ed.ctx
            .announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
    });
    *kind.debounce(ed).borrow_mut() = Some(id);
}

fn platform_label(caps: &Capabilities) -> &str {
    if caps.os.is_empty() {
        "this system"
    } else {
        caps.os.as_str()
    }
}

fn website_group_description(mode: WebsiteMode, caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match mode {
        WebsiteMode::Block => "Blocked in every browser. Subdomains are included.".to_string(),
        WebsiteMode::Allow => match caps.website_allowlist_coverage() {
            WebsiteAllowlistCoverage::Full => {
                "Every other website is blocked while the block is on. Subdomains are included; \
                 websites of filter lists stay blocked."
                    .to_string()
            }
            WebsiteAllowlistCoverage::BrowserOnly => {
                match (caps.chromium_policies, caps.firefox_policies) {
                    (true, true) => format!(
                        "Every other website is blocked in Chrome, Edge, Brave, Chromium, and \
                         Firefox while the block is on. Subdomains are included; websites of \
                         filter lists stay blocked. System-wide HTTPS filtering isn't available \
                         on {os}, so unmanaged browsers and other apps can bypass this allowlist. \
                         Restart already-open Firefox windows for policy changes to take effect."
                    ),
                    (false, true) => format!(
                        "Every other website is blocked in Firefox only while the block is on. \
                         Subdomains are included; websites of filter lists stay blocked. \
                         System-wide HTTPS filtering and Chromium policies aren't available on \
                         {os}, so Chrome, Edge, Brave, Safari, other unmanaged browsers, and \
                         other apps can bypass this allowlist. Restart already-open Firefox \
                         windows for policy changes to take effect."
                    ),
                    (true, false) => format!(
                        "Every other website is blocked in Chrome, Edge, Brave, and Chromium \
                         while the block is on. Subdomains are included; websites of filter lists \
                         stay blocked. System-wide HTTPS filtering isn't available on {os}, so \
                         Firefox, other unmanaged browsers, and other apps can bypass this \
                         allowlist."
                    ),
                    (false, false) => format!(
                        "Every other website is blocked in supported browsers while the block is \
                         on. Subdomains are included; websites of filter lists stay blocked. \
                         System-wide HTTPS filtering isn't available on {os}, so unmanaged \
                         browsers and other apps can bypass this allowlist. Restart already-open \
                         Firefox windows for policy changes to take effect."
                    ),
                }
            }
            WebsiteAllowlistCoverage::None => format!(
                "Blocking all websites except these isn't available on {os} yet. \
                 Websites of filter lists are still blocked."
            ),
        },
    }
}

fn browser_scoped_rules_note(caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match (caps.chromium_policies, caps.firefox_policies) {
        (true, true) => "URL path rules, wildcard rules, and domains with path exceptions apply \
             in Chrome, Edge, Brave, Chromium, and Firefox only — unmanaged browsers and other \
             apps aren't filtered. Restart already-open Firefox windows for policy changes to \
             take effect."
            .to_string(),
        (false, true) => format!(
            "URL path rules, wildcard rules, and domains with path exceptions apply in Firefox \
             only on {os} — Chrome, Edge, Brave, Safari, other unmanaged browsers, and other apps \
             aren't filtered. Restart already-open Firefox windows for policy changes to take \
             effect."
        ),
        (true, false) => format!(
            "URL path rules, wildcard rules, and domains with path exceptions apply in Chrome, \
             Edge, Brave, and Chromium only on {os} — Firefox, other unmanaged browsers, and \
             other apps aren't filtered."
        ),
        (false, false) if caps.browser_policies => format!(
            "URL path rules, wildcard rules, and domains with path exceptions apply in supported \
             browsers only on {os} — unmanaged browsers and other apps aren't filtered. Restart \
             already-open Firefox windows for policy changes to take effect."
        ),
        (false, false) => format!(
            "URL path rules, wildcard rules, and domains with path exceptions require browser \
             policies, which aren't available on {os}."
        ),
    }
}

fn website_group_description_for_rules(
    mode: WebsiteMode,
    caps: &Capabilities,
    has_browser_scoped: bool,
) -> String {
    let base = website_group_description(mode, caps);
    if !has_browser_scoped {
        return base;
    }
    let needs_note = match mode {
        WebsiteMode::Block => true,
        WebsiteMode::Allow => caps.website_allowlist_coverage() == WebsiteAllowlistCoverage::Full,
    };
    if needs_note {
        format!("{base} {}", browser_scoped_rules_note(caps))
    } else {
        base
    }
}

fn allow_only_subtitle(caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match caps.website_allowlist_coverage() {
        WebsiteAllowlistCoverage::Full => {
            "Only the websites on the list may be reached".to_string()
        }
        WebsiteAllowlistCoverage::BrowserOnly => {
            match (caps.chromium_policies, caps.firefox_policies) {
                (true, true) => format!(
                    "Applies to Chrome, Edge, Brave, Chromium, and Firefox on {os} — unmanaged \
                     browsers aren't filtered and already-open Firefox windows must restart"
                ),
                (false, true) => format!(
                    "Applies to Firefox only on {os} — Chrome, Safari, and other unmanaged \
                     browsers aren't filtered, and already-open Firefox windows must restart"
                ),
                (true, false) => format!(
                    "Applies to Chromium-based browsers only on {os} — Firefox and other \
                     unmanaged browsers aren't filtered"
                ),
                (false, false) => format!(
                    "Applies to supported browsers only on {os} — unmanaged browsers aren't \
                     filtered and already-open Firefox windows must restart"
                ),
            }
        }
        WebsiteAllowlistCoverage::None => {
            format!("Isn't available on {os} yet — turn off to block specific websites instead")
        }
    }
}

pub(super) fn update_exceptions_visibility(ed: &Editor) {
    let visible = ed.draft.borrow().should_show_exceptions();
    ed.exceptions_group.set_visible(visible);
    if !visible {
        if !ed.add_exception.text().is_empty() {
            ed.add_exception.set_text("");
        }
        ed.exception_error.clear();
    }
}

struct DomainListRenderSpec {
    kind: DomainListKind,
    title: &'static str,
    empty_title: &'static str,
    remove_label_prefix: &'static str,
    show_more_nouns: (&'static str, &'static str),
    can_clear: bool,
}

fn render_domain_list(ed: &Rc<Editor>, spec: DomainListRenderSpec) {
    let kind = spec.kind;
    let search = kind.search(ed);
    let limit_cell = kind.limit(ed);
    let query = search.text().to_string();
    let limit = limit_cell.get().max(PAGE_SIZE);
    let (total, matched, remaining, filtering, visible) = {
        let draft = ed.draft.borrow();
        let items = match kind {
            DomainListKind::Sites => &draft.config.websites,
            DomainListKind::Exceptions => &draft.config.website_exceptions,
        };
        let page = filter_and_paginate(items, &query, limit);
        let visible: Vec<_> = page
            .visible
            .into_iter()
            .map(|domain| {
                let (removable, browser_reason) = match kind {
                    DomainListKind::Sites => (
                        draft.removable_site(domain),
                        draft.browser_scoped_site_reason(domain),
                    ),
                    DomainListKind::Exceptions => (
                        draft.removable_exception(domain),
                        is_path_or_wildcard_rule(domain)
                            .then_some("Path exception — enforced in supported browsers only"),
                    ),
                };
                (domain.to_string(), removable, browser_reason)
            })
            .collect();
        (
            page.total,
            page.matched,
            page.remaining,
            page.filtering,
            visible,
        )
    };
    search.set_visible(total > 0);
    if total == 0 {
        limit_cell.set(PAGE_SIZE);
        if !search.text().is_empty() {
            search.set_text("");
        }
    }
    kind.group(ed)
        .set_title(&format_group_title(spec.title, matched, total, filtering));
    update_exceptions_visibility(ed);
    let trimmed_query = query.trim().to_string();
    let add_entry = kind.add_entry(ed);
    rebuild_listbox(
        kind.listbox(ed),
        &[search.upcast_ref(), add_entry.upcast_ref()],
        |list_box| {
            list_box.set_visible(total > 0);
            if total > 0 && filtering && visible.is_empty() {
                let empty = adw::ActionRow::builder()
                    .title(spec.empty_title)
                    .subtitle(format!(
                        "No entries match “{}”",
                        glib::markup_escape_text(&trimmed_query)
                    ))
                    .activatable(false)
                    .build();
                set_row_key(&empty, "__empty__");
                empty.add_css_class("muted-text");
                list_box.append(&empty);
            }
            for (domain, removable, browser_reason) in visible {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&domain).as_str())
                    .build();
                set_row_key(&row, &domain);
                row.add_prefix(&decorative_icon("dw-globe-symbolic"));
                if let Some(reason) = browser_reason {
                    row.set_subtitle(reason);
                    row.add_suffix(&pill("Browser-only", ""));
                }
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("{} {domain}", spec.remove_label_prefix),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(removable);
                let ed2 = ed.clone();
                rm.connect_clicked(move |_| match kind {
                    DomainListKind::Sites => {
                        ed2.draft.borrow_mut().remove_site(&domain);
                        render_sites(&ed2);
                    }
                    DomainListKind::Exceptions => {
                        ed2.draft.borrow_mut().remove_exception(&domain);
                        render_exceptions(&ed2);
                        render_sites(&ed2);
                    }
                });
                row.add_suffix(&rm);
                list_box.append(&row);
            }
            if remaining > 0 {
                let more = adw::ButtonRow::builder()
                    .title(format_show_more_label(remaining))
                    .build();
                set_row_key(&more, "__more__");
                let ed2 = ed.clone();
                let (singular, plural_noun) = spec.show_more_nouns;
                more.connect_activated(move |row| {
                    let had_focus = has_focus_within(row);
                    let first_new_index = row.index();
                    let next_limit = kind.limit(&ed2).get().saturating_add(PAGE_SIZE);
                    kind.limit(&ed2).set(next_limit);
                    match kind {
                        DomainListKind::Sites => render_sites(&ed2),
                        DomainListKind::Exceptions => render_exceptions(&ed2),
                    }
                    let shown = next_limit.min(matched);
                    ed2.ctx.announce(
                        &format_show_more_announcement(shown, matched, singular, plural_noun),
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                    if had_focus {
                        focus_listbox(
                            kind.listbox(&ed2),
                            None,
                            first_new_index,
                            &[
                                kind.add_entry(&ed2).upcast_ref(),
                                kind.search(&ed2).upcast_ref(),
                            ],
                        );
                    }
                });
                list_box.append(&more);
            }
            if matches!(kind, DomainListKind::Sites) && total > 10 && spec.can_clear {
                let clear = adw::ButtonRow::builder()
                    .title("Remove All Websites")
                    .start_icon_name("edit-clear-all-symbolic")
                    .build();
                set_row_key(&clear, "__clear__");
                clear.add_css_class("destructive-action");
                let ed2 = ed.clone();
                clear.connect_activated(move |_| {
                    let count = ed2.draft.borrow().config.websites.len();
                    let d = adw::AlertDialog::new(
                        Some("Remove all websites?"),
                        Some(&format!(
                            "This will remove {} from this block. You can still cancel by leaving \
                             the editor without saving.",
                            plural(count, "website", "websites")
                        )),
                    );
                    d.add_response("cancel", "Cancel");
                    d.add_response("remove", "Remove All");
                    d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                    d.set_default_response(Some("cancel"));
                    d.set_close_response("cancel");
                    let ed3 = ed2.clone();
                    let fallbacks: [&gtk::Widget; 2] =
                        [ed2.add_site.upcast_ref(), ed2.sites_search.upcast_ref()];
                    present_alert_dialog_with_focus(&d, &ed2.ctx.window, &fallbacks, move |r| {
                        if r == "remove" {
                            ed3.draft.borrow_mut().clear_sites();
                            ed3.sites_limit.set(PAGE_SIZE);
                            render_sites(&ed3);
                        }
                    });
                });
                list_box.append(&clear);
            }
        },
    );
    ed.refresh_usage_limit();
}

fn render_sites(ed: &Rc<Editor>) {
    let (mode, can_add, can_clear, has_browser_scoped) = {
        let draft = ed.draft.borrow();
        (
            draft.config.website_mode,
            draft.can_add_sites(),
            !draft.locked || draft.original.website_mode == WebsiteMode::Allow,
            draft.has_browser_scoped_rules(),
        )
    };
    let caps = ed.ctx.store.capabilities();
    let description = website_group_description_for_rules(mode, &caps, has_browser_scoped);
    let (title, add_title, search_label, empty_title) = match mode {
        WebsiteMode::Block => (
            "Websites",
            "Add website or URL path, e.g. reddit.com or youtube.com/shorts",
            "Search websites",
            "No matching websites",
        ),
        WebsiteMode::Allow => (
            "Allowed websites",
            "Allow website or URL path, e.g. docs.rs or youtube.com/@mitocw",
            "Search allowed websites",
            "No matching allowed websites",
        ),
    };
    if ed.sites_group.is_sensitive() {
        ed.sites_group.set_description(Some(&description));
    }
    ed.add_site.set_title(add_title);
    ed.add_site.set_sensitive(can_add);
    ed.import_sites
        .set_sensitive(can_add && !ed.importing.get());
    ed.sites_search.set_placeholder_text(Some(search_label));
    a11y::set_label(&ed.sites_search, search_label);
    render_domain_list(
        ed,
        DomainListRenderSpec {
            kind: DomainListKind::Sites,
            title,
            empty_title,
            remove_label_prefix: "Remove website",
            show_more_nouns: ("website", "websites"),
            can_clear,
        },
    );
}

fn render_exceptions(ed: &Rc<Editor>) {
    let can_add = ed.draft.borrow().can_add_exceptions();
    ed.add_exception.set_sensitive(can_add);
    render_domain_list(
        ed,
        DomainListRenderSpec {
            kind: DomainListKind::Exceptions,
            title: "Website exceptions",
            empty_title: "No matching website exceptions",
            remove_label_prefix: "Remove website exception",
            show_more_nouns: ("website exception", "website exceptions"),
            can_clear: false,
        },
    );
}

/// Maximum file size accepted by `Import…` (32 MiB) so accidentally picking
/// a huge binary file cannot exhaust memory.
const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;

async fn import_file_async(
    file: gio::File,
    max_bytes: usize,
    cancellable: gio::Cancellable,
) -> Result<lists::ParsedDomainList, ReadImportError> {
    let bytes = read_file_bounded_async(&file, max_bytes, Some(&cancellable)).await?;
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let parsed = lists::parse_website_import_bytes(&bytes);
        let _ = tx.send_blocking(parsed);
    });
    let Ok(parsed) = rx.recv().await else {
        return Err(ReadImportError::Cancelled);
    };
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    Ok(parsed)
}

fn finish_import_guard(ed: &Editor, cancellable: &gio::Cancellable, focus_guard: &AsyncFocusGuard) {
    let mut slot = ed.import_cancellable.borrow_mut();
    if slot.as_ref() == Some(cancellable) {
        *slot = None;
    }
    ed.importing.set(false);
    ed.import_sites
        .set_sensitive(ed.draft.borrow().can_add_sites());
    focus_guard.restore_or_fallback(&[ed.add_site.upcast_ref(), ed.sites_search.upcast_ref()]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnoredExceptionsReason {
    AllowOnlyMode,
    LockedBlock,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ImportFeedback {
    pub(crate) added_sites: usize,
    pub(crate) sites_over_limit: usize,
    pub(crate) added_exceptions: usize,
    pub(crate) exceptions_over_limit: usize,
    pub(crate) ignored_exceptions: usize,
    pub(crate) ignored_exceptions_reason: Option<IgnoredExceptionsReason>,
    pub(crate) ignored_window_titles: usize,
    pub(crate) ignored_apps: usize,
    pub(crate) ignored_usage_limits: usize,
    pub(crate) skipped: usize,
}

fn join_english_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

#[cfg(test)]
pub(crate) fn format_import_summary(added: usize, over_limit: usize, skipped: usize) -> String {
    format_import_summary_with_exceptions(added, over_limit, 0, 0, skipped)
}

#[cfg(test)]
pub(crate) fn format_import_summary_with_exceptions(
    added_sites: usize,
    sites_over_limit: usize,
    added_exceptions: usize,
    exceptions_over_limit: usize,
    skipped: usize,
) -> String {
    format_import_feedback(ImportFeedback {
        added_sites,
        sites_over_limit,
        added_exceptions,
        exceptions_over_limit,
        skipped,
        ..ImportFeedback::default()
    })
}

pub(crate) fn format_import_feedback(feedback: ImportFeedback) -> String {
    let mut msg = if feedback.added_exceptions > 0 {
        format!(
            "Imported {} and {}",
            plural(feedback.added_sites, "website", "websites"),
            plural(feedback.added_exceptions, "exception", "exceptions")
        )
    } else {
        format!(
            "Imported {}",
            plural(feedback.added_sites, "website", "websites")
        )
    };
    let over_limit = feedback.sites_over_limit + feedback.exceptions_over_limit;
    if over_limit > 0 {
        msg.push_str(&format!(", {over_limit} over the limit of {MAX_WEBSITES}"));
    }
    if feedback.ignored_exceptions > 0 {
        let count = plural(feedback.ignored_exceptions, "exception", "exceptions");
        match feedback.ignored_exceptions_reason {
            Some(IgnoredExceptionsReason::AllowOnlyMode) => {
                msg.push_str(&format!(
                    ", ignored {count} (allow-only mode does not use exceptions)"
                ));
            }
            Some(IgnoredExceptionsReason::LockedBlock) => {
                msg.push_str(&format!(
                    ", ignored {count} (cannot add exceptions while locked)"
                ));
            }
            None => {
                msg.push_str(&format!(", ignored {count}"));
            }
        }
    }
    if feedback.skipped > 0 {
        msg.push_str(&format!(
            ", skipped {}",
            plural(feedback.skipped, "line", "lines")
        ));
    }
    if feedback.added_sites > 0 || feedback.added_exceptions > 0 {
        msg.push_str(". Save to apply.");
    } else {
        msg.push('.');
    }

    let mut non_website = Vec::new();
    if feedback.ignored_window_titles > 0 {
        non_website.push(plural(
            feedback.ignored_window_titles,
            "window title",
            "window titles",
        ));
    }
    if feedback.ignored_apps > 0 {
        non_website.push(plural(feedback.ignored_apps, "app", "apps"));
    }
    if feedback.ignored_usage_limits > 0 {
        non_website.push(plural(
            feedback.ignored_usage_limits,
            "daily limit",
            "daily limits",
        ));
    }
    if !non_website.is_empty() {
        msg.push_str(&format!(
            " {} can be imported via Settings backup import.",
            join_english_list(&non_website)
        ));
    }
    msg
}

fn import_sites(ed: &Rc<Editor>) {
    if ed.importing.get() || !ed.draft.borrow().can_add_sites() {
        return;
    }
    let lists_filter = gtk::FileFilter::new();
    lists_filter.set_name(Some("Website lists, Cold Turkey (.ctb), and LeechBlock"));
    lists_filter.add_mime_type("text/plain");
    lists_filter.add_mime_type("application/json");
    lists_filter.add_pattern("hosts*");
    lists_filter.add_pattern("*.txt");
    lists_filter.add_pattern("*.list");
    lists_filter.add_pattern("*.ctb");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&lists_filter);
    filters.append(&all);
    let dialog = gtk::FileDialog::builder()
        .title("Import Websites")
        .modal(true)
        .filters(&filters)
        .build();

    let focus_guard = AsyncFocusGuard::capture(&ed.import_sites);
    let cancellable = gio::Cancellable::new();
    ed.importing.set(true);
    ed.import_sites.set_sensitive(false);
    *ed.import_cancellable.borrow_mut() = Some(cancellable.clone());

    let ed_weak = Rc::downgrade(ed);
    let sites_weak = ed.sites.downgrade();
    let cancellable_cb = cancellable.clone();
    dialog.open(
        Some(&ed.ctx.window.clone()),
        Some(&cancellable),
        move |res| {
            let Ok(file) = res else {
                if !cancellable_cb.is_cancelled()
                    && let Some(ed) = ed_weak.upgrade()
                {
                    finish_import_guard(&ed, &cancellable_cb, &focus_guard);
                }
                return;
            };
            let ed_weak = ed_weak.clone();
            let sites_weak = sites_weak.clone();
            let cancellable = cancellable_cb.clone();
            let focus_guard = focus_guard.clone();
            glib::spawn_future_local(async move {
                let result = import_file_async(file, MAX_IMPORT_BYTES, cancellable.clone()).await;
                if cancellable.is_cancelled() {
                    return;
                }
                let (Some(ed), Some(_sites)) = (ed_weak.upgrade(), sites_weak.upgrade()) else {
                    return;
                };
                match result {
                    Ok(parsed) => {
                        let feedback = {
                            let mut draft = ed.draft.borrow_mut();
                            let (added_sites, sites_over_limit) =
                                draft.import_unique_sites(parsed.domains);
                            let (
                                added_exceptions,
                                exceptions_over_limit,
                                ignored_exceptions,
                                ignored_exceptions_reason,
                            ) = if parsed.exceptions.is_empty() {
                                (0, 0, 0, None)
                            } else if draft.config.website_mode != WebsiteMode::Block {
                                (
                                    0,
                                    0,
                                    parsed.exceptions.len(),
                                    Some(IgnoredExceptionsReason::AllowOnlyMode),
                                )
                            } else if !draft.can_add_exceptions() {
                                (
                                    0,
                                    0,
                                    parsed.exceptions.len(),
                                    Some(IgnoredExceptionsReason::LockedBlock),
                                )
                            } else {
                                let (added, over) =
                                    draft.import_unique_exceptions(parsed.exceptions);
                                (added, over, 0, None)
                            };
                            ImportFeedback {
                                added_sites,
                                sites_over_limit,
                                added_exceptions,
                                exceptions_over_limit,
                                ignored_exceptions,
                                ignored_exceptions_reason,
                                ignored_window_titles: parsed.ignored_window_titles,
                                ignored_apps: parsed.ignored_apps,
                                ignored_usage_limits: parsed.ignored_usage_limits,
                                skipped: parsed.skipped,
                            }
                        };
                        render_sites(&ed);
                        render_exceptions(&ed);
                        ed.site_error.clear();
                        let msg = format_import_feedback(feedback);
                        ed.site_status.set(&msg);
                        finish_import_guard(&ed, &cancellable, &focus_guard);
                    }
                    Err(ReadImportError::Cancelled) => {}
                    Err(ReadImportError::TooLarge(limit)) => {
                        finish_import_guard(&ed, &cancellable, &focus_guard);
                        ed.site_status.clear();
                        ed.site_error.set_for(
                            &ed.import_sites,
                            &format!(
                                "Couldn't read the file: file exceeds the {} MiB import limit",
                                limit / (1024 * 1024)
                            ),
                        );
                    }
                    Err(ReadImportError::Io(e)) => {
                        finish_import_guard(&ed, &cancellable, &focus_guard);
                        ed.site_status.clear();
                        ed.site_error.set_for(
                            &ed.import_sites,
                            &crate::util::log_and_format_file_read_error(&e),
                        );
                    }
                }
            });
        },
    );
}

fn apps_group_title(mode: AppMode, count: usize) -> String {
    let title = match mode {
        AppMode::Block => "Applications",
        AppMode::Allow => "Allowed applications",
    };
    if count == 0 {
        title.to_string()
    } else {
        format!("{title} ({count})")
    }
}

fn build_app_row(
    ed: &Rc<Editor>,
    rule: &str,
    removable: bool,
    installed: &[apps::AppEntry],
    index: &apps::AppRuleIndex,
) -> adw::ActionRow {
    let (name, icon) = index.describe_rule(rule, installed);
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&name).as_str())
        .build();
    set_row_key(&row, rule);
    if name != *rule {
        row.set_subtitle(&glib::markup_escape_text(rule));
    }
    row.add_prefix(&decorative_gicon(
        icon.as_ref(),
        "application-x-executable-symbolic",
        24,
    ));
    let rm = icon_button_labeled(
        "user-trash-symbolic",
        "Remove",
        &format!("Remove app {name}"),
    );
    set_control_name(&rm, "remove");
    rm.set_sensitive(removable);
    let (ed2, rule_owned) = (ed.clone(), rule.to_string());
    rm.connect_clicked(move |_| {
        ed2.draft.borrow_mut().remove_app(&rule_owned);
        render_apps(&ed2);
    });
    row.add_suffix(&rm);
    row
}

fn listbox_row_count(list: &gtk::ListBox) -> usize {
    let mut count = 0;
    let mut child = list.first_child();
    while let Some(c) = child {
        if c.is::<gtk::ListBoxRow>() {
            count += 1;
        }
        child = c.next_sibling();
    }
    count
}

fn sync_app_rows_incremental(
    ed: &Rc<Editor>,
    mode: AppMode,
    added: &[String],
    removed: &[String],
    expected_total: usize,
) {
    if !added.is_empty() {
        let installed = ed.installed.borrow();
        let installed_index = ed.installed_index.borrow();
        let draft = ed.draft.borrow();
        for rule in added {
            let row = build_app_row(
                ed,
                rule,
                draft.removable_app(rule),
                &installed,
                &installed_index,
            );
            ed.apps.prepend(&row);
        }
    }
    if !removed.is_empty() {
        let removed_set: HashSet<&str> = removed.iter().map(String::as_str).collect();
        let mut to_remove = Vec::with_capacity(removed_set.len());
        let mut child = ed.apps.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            if let Ok(row) = c.downcast::<gtk::ListBoxRow>()
                && row_key(&row).is_some_and(|k| removed_set.contains(k.as_str()))
            {
                to_remove.push(row);
                if to_remove.len() == removed_set.len() {
                    break;
                }
            }
            child = next;
        }
        for row in to_remove {
            ed.apps.remove(&row);
        }
    }
    ed.apps.set_visible(expected_total > 0);
    ed.apps_group
        .set_title(&apps_group_title(mode, expected_total));
    if listbox_row_count(&ed.apps) != expected_total {
        render_apps(ed);
    }
}

const LINUX_ALLOW_TOGGLE_FALLBACK_ERROR: &str = "This app can't be allowed on Linux. Only system-installed apps, system Flatpaks, and Snaps can be verified for allow-only mode.";

fn apps_group_description(mode: AppMode, caps: &Capabilities) -> String {
    match mode {
        AppMode::Block => "Closed as soon as they start while the block is on.".to_string(),
        AppMode::Allow if caps.app_allowlist => if cfg!(target_os = "linux") {
            "Every other app is closed while the block is on. On Linux, only system-installed \
             apps, system Flatpaks, and Snaps can be allowed; apps installed only for your \
             user account cannot be added. Your desktop and system services keep running; \
             apps of filter lists stay blocked."
        } else {
            "Every other app is closed while the block is on. Your desktop and system \
             services keep running; apps of filter lists stay blocked."
        }
        .to_string(),
        AppMode::Allow => format!(
            "Blocking all apps except these isn't available on {} yet. \
             Apps of filter lists are still blocked.",
            caps.os
        ),
    }
}

pub(super) fn render_apps(ed: &Rc<Editor>) {
    let (list, mode, can_add) = {
        let draft = ed.draft.borrow();
        (
            draft.config.apps.clone(),
            draft.config.app_mode,
            draft.can_add_apps(),
        )
    };
    let caps = ed.ctx.store.capabilities();
    let description = apps_group_description(mode, &caps);
    let add = match mode {
        AppMode::Block => "Add by process name, e.g. steam",
        AppMode::Allow if caps.app_allowlist => {
            if cfg!(target_os = "linux") {
                "Allow by path or sandbox ID, e.g. /usr/bin/firefox, flatpak:org.mozilla.firefox"
            } else {
                "Allow by process name, e.g. heptabase"
            }
        }
        AppMode::Allow => "Allow by process name, e.g. heptabase",
    };
    if ed.apps_group.is_sensitive() {
        ed.apps_group.set_description(Some(&description));
    }
    ed.add_app.set_title(add);
    ed.add_app.set_sensitive(can_add);
    ed.choose_app.set_sensitive(can_add);
    ed.apps_group.set_title(&apps_group_title(mode, list.len()));
    let installed = ed.installed.borrow();
    let installed_index = ed.installed_index.borrow();
    let draft = ed.draft.borrow();
    rebuild_listbox(
        &ed.apps,
        &[ed.add_app.upcast_ref(), ed.choose_app.upcast_ref()],
        |apps_box| {
            apps_box.set_visible(!list.is_empty());
            for rule in list.iter().rev() {
                let row = build_app_row(
                    ed,
                    rule,
                    draft.removable_app(rule),
                    &installed,
                    &installed_index,
                );
                apps_box.append(&row);
            }
        },
    );
    drop(draft);
    ed.refresh_usage_limit();
}

fn commit_pending_domain(ed: &Rc<Editor>, kind: DomainListKind) -> bool {
    let entry = kind.add_entry(ed);
    let error = kind.error(ed);
    let text = entry.text().to_string();
    if text.trim().is_empty() {
        return true;
    }
    let res = {
        let mut draft = ed.draft.borrow_mut();
        match kind {
            DomainListKind::Sites => draft.add_sites(&text),
            DomainListKind::Exceptions => draft.add_exceptions(&text),
        }
    };
    match res {
        Ok(()) => {
            entry.set_text("");
            error.clear();
            match kind {
                DomainListKind::Sites => render_sites(ed),
                DomainListKind::Exceptions => {
                    render_exceptions(ed);
                    render_sites(ed);
                }
            }
            true
        }
        Err(e) => {
            error.set_for(entry, &e);
            false
        }
    }
}

pub(super) fn commit_pending_site(ed: &Rc<Editor>) -> bool {
    commit_pending_domain(ed, DomainListKind::Sites)
}

pub(super) fn commit_pending_exception(ed: &Rc<Editor>) -> bool {
    if !ed.draft.borrow().should_show_exceptions() {
        return true;
    }
    commit_pending_domain(ed, DomainListKind::Exceptions)
}

pub(super) fn commit_pending_app(ed: &Rc<Editor>) -> bool {
    let text = ed.add_app.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    #[cfg(target_os = "linux")]
    let text = {
        let allow_mode = ed.draft.borrow().config.app_mode == AppMode::Allow;
        if allow_mode {
            match deepwork_core::model::resolve_linux_allow_rule(&text) {
                Ok(canonical) => canonical,
                Err(e) => {
                    ed.app_error.set(&e.0);
                    return false;
                }
            }
        } else {
            text
        }
    };
    let res = ed.draft.borrow_mut().add_apps(&[text]);
    match res {
        Ok(()) => {
            ed.add_app.set_text("");
            ed.app_error.clear();
            render_apps(ed);
            true
        }
        Err(e) => {
            ed.app_error.set(&e);
            false
        }
    }
}

pub(super) fn build_website_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let (mode, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.website_mode, draft.locked)
    };
    let allow_only = adw::SwitchRow::builder()
        .title("Block all websites except these")
        .subtitle(allow_only_subtitle(caps))
        .active(mode == WebsiteMode::Allow)
        .sensitive(!locked && (caps.website_allowlist || mode == WebsiteMode::Allow))
        .visible(caps.website_allowlist || mode == WebsiteMode::Allow)
        .build();
    {
        let ed = ed.clone();
        allow_only.connect_active_notify(move |row| {
            let mode = if row.is_active() {
                WebsiteMode::Allow
            } else {
                WebsiteMode::Block
            };
            let mut pending = ed.add_site.text().to_string();
            let changed = ed.draft.borrow_mut().set_website_mode(mode, &mut pending);
            if changed {
                ed.add_site.set_text(&pending);
                ed.site_error.clear();
                ed.sites_limit.set(PAGE_SIZE);
                render_sites(&ed);
            }
        });
    }
    ed.sites_group.add(&allow_only);
    let add_site = ed.add_site.clone();
    ed.site_error.clear_on_changed(&add_site);
    let import = ed.import_sites.clone();
    import.add_css_class("flat");
    {
        let ed = ed.clone();
        import.connect_clicked(move |_| import_sites(&ed));
    }
    ed.sites_group.set_header_suffix(Some(&import));
    {
        let ed = ed.clone();
        add_site.connect_apply(move |_| {
            commit_pending_site(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_site.connect_entry_activated(move |_| {
            commit_pending_site(&ed);
        });
    }
    ed.sites_group.add(&add_site);
    ed.sites_group.add(ed.site_error.widget());
    ed.sites_group.add(ed.site_status.widget());
    set_control_name(&ed.sites_search, "sites-search");
    {
        let sites_search = ed.sites_search.clone();
        let ed = ed.clone();
        sites_search.connect_search_changed(move |_| {
            ed.sites_limit.set(PAGE_SIZE);
            render_sites(&ed);
            schedule_domain_announce(&ed, DomainListKind::Sites);
        });
    }
    ed.sites_group.add(&ed.sites_search);
    ed.sites_group.add(&ed.sites);

    let add_exception = ed.add_exception.clone();
    ed.exception_error.clear_on_changed(&add_exception);
    {
        let ed = ed.clone();
        add_exception.connect_apply(move |_| {
            commit_pending_exception(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_exception.connect_entry_activated(move |_| {
            commit_pending_exception(&ed);
        });
    }
    ed.exceptions_group.add(&add_exception);
    ed.exceptions_group.add(ed.exception_error.widget());
    set_control_name(&ed.exceptions_search, "exceptions-search");
    a11y::set_label(&ed.exceptions_search, "Search website exceptions");
    {
        let exceptions_search = ed.exceptions_search.clone();
        let ed = ed.clone();
        exceptions_search.connect_search_changed(move |_| {
            ed.exceptions_limit.set(PAGE_SIZE);
            render_exceptions(&ed);
            schedule_domain_announce(&ed, DomainListKind::Exceptions);
        });
    }
    ed.exceptions_group.add(&ed.exceptions_search);
    ed.exceptions_group.add(&ed.exceptions);

    render_sites(ed);
    render_exceptions(ed);
}

pub(super) fn build_app_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let (mode, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.app_mode, draft.locked)
    };
    let allow_only = adw::SwitchRow::builder()
        .title("Block all apps except these")
        .subtitle(if caps.app_allowlist {
            "Only the apps on the list may run".to_string()
        } else {
            format!(
                "Isn't available on {} yet — turn off to block specific apps instead",
                caps.os
            )
        })
        .active(mode == AppMode::Allow)
        .sensitive(!locked && (caps.app_allowlist || mode == AppMode::Allow))
        .visible(caps.app_allowlist || mode == AppMode::Allow)
        .build();
    {
        let ed = ed.clone();
        allow_only.connect_active_notify(move |row| {
            let mode = if row.is_active() {
                AppMode::Allow
            } else {
                AppMode::Block
            };
            let mut pending = ed.add_app.text().to_string();
            let changed = ed.draft.borrow_mut().set_app_mode(mode, &mut pending);
            if changed {
                ed.add_app.set_text(&pending);
                ed.app_error.clear();
                render_apps(&ed);
            }
        });
    }
    ed.apps_group.add(&allow_only);
    let add_app = ed.add_app.clone();
    ed.app_error.clear_on_changed(&add_app);
    let choose = ed.choose_app.clone();
    choose.add_css_class("flat");
    {
        let ed = ed.clone();
        choose.connect_clicked(move |_| {
            let (mode, selected, fixed) = {
                let draft = ed.draft.borrow();
                let fixed = if draft.locked && draft.original.app_mode == AppMode::Block {
                    draft.original.apps.clone()
                } else {
                    vec![]
                };
                (draft.config.app_mode, draft.config.apps.clone(), fixed)
            };
            if ed.installed.borrow().is_empty()
                && let Some(cached) = apps::cached_installed()
            {
                ed.set_installed(apps::resolve_installed(cached));
            }
            let ed2 = ed.clone();
            let installed = ed.installed.borrow();
            dialogs::choose_app(
                &ed.ctx,
                &installed,
                mode,
                selected,
                fixed,
                move |entry, active| {
                    let result: Result<(Vec<String>, Vec<String>), String> = if active {
                        let before_len = ed2.draft.borrow().config.apps.len();
                        let add_res = if cfg!(target_os = "linux") && mode == AppMode::Allow {
                            match &entry.allow_path {
                                Some(path) => {
                                    ed2.draft.borrow_mut().add_apps(std::slice::from_ref(path))
                                }
                                None => Err(LINUX_ALLOW_TOGGLE_FALLBACK_ERROR.into()),
                            }
                        } else {
                            ed2.draft.borrow_mut().add_apps(&entry.rules)
                        };
                        add_res.map(|()| {
                            let added = ed2.draft.borrow().config.apps[before_len..].to_vec();
                            (added, Vec::new())
                        })
                    } else {
                        let removed = if cfg!(target_os = "linux") && mode == AppMode::Allow {
                            if let Some(path) = &entry.allow_path {
                                ed2.draft
                                    .borrow_mut()
                                    .remove_apps(std::slice::from_ref(path))
                            } else {
                                Vec::new()
                            }
                        } else {
                            ed2.draft.borrow_mut().remove_apps(&entry.rules)
                        };
                        Ok((Vec::new(), removed))
                    };
                    match result {
                        Ok((added, removed)) => {
                            ed2.app_error.clear();
                            let (after_len, updated) = {
                                let draft = ed2.draft.borrow();
                                (draft.config.apps.len(), draft.config.apps.clone())
                            };
                            sync_app_rows_incremental(&ed2, mode, &added, &removed, after_len);
                            Ok(updated)
                        }
                        Err(e) => Err(e),
                    }
                },
            );
        });
    }
    ed.apps_group.set_header_suffix(Some(&choose));
    {
        let ed = ed.clone();
        add_app.connect_apply(move |_| {
            commit_pending_app(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_app.connect_entry_activated(move |_| {
            commit_pending_app(&ed);
        });
    }
    ed.apps_group.add(&add_app);
    ed.apps_group.add(ed.app_error.widget());
    ed.apps_group.add(&ed.apps);
    render_apps(ed);
}

pub(crate) fn should_show_window_titles(caps: &Capabilities, rule_count: usize) -> bool {
    caps.window_titles || rule_count > 0
}

fn window_title_group_description(caps: &Capabilities) -> String {
    if caps.window_titles {
        "Windows whose title matches are asked to close while the block is on. \
         Plain text matches anywhere in a title (case-insensitive); use * for wildcard patterns."
            .to_string()
    } else if caps.os == "Linux" {
        "Blocking by window title isn't available on Wayland sessions yet (supported on \
         Linux X11 and Windows). Existing rules are kept on this block."
            .to_string()
    } else {
        format!(
            "Blocking by window title isn't available on {} yet (supported on Windows and \
             Linux X11). Existing rules are kept on this block.",
            platform_label(caps)
        )
    }
}

pub(super) fn render_window_titles(ed: &Rc<Editor>) {
    let list = ed.draft.borrow().config.window_titles.clone();
    let caps = ed.ctx.store.capabilities();
    let visible = should_show_window_titles(&caps, list.len());
    if !visible {
        if !ed.add_window_title.text().is_empty() {
            ed.add_window_title.set_text("");
        }
        ed.window_title_error.clear();
    }
    ed.window_titles_group
        .set_description(Some(&window_title_group_description(&caps)));
    ed.window_titles_group.set_title(&if list.is_empty() {
        "Window titles".to_string()
    } else {
        format!("Window titles ({})", list.len())
    });
    ed.add_window_title.set_sensitive(caps.window_titles);
    rebuild_listbox(
        &ed.window_titles,
        &[
            ed.add_window_title.upcast_ref(),
            ed.add_app.upcast_ref(),
            ed.add_site.upcast_ref(),
        ],
        |titles_box| {
            titles_box.set_visible(!list.is_empty());
            ed.window_titles_group.set_visible(visible);
            for pattern in list.iter().rev() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(pattern).as_str())
                    .build();
                set_row_key(&row, pattern);
                row.add_prefix(&decorative_icon("window-new-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove window title {pattern}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_window_title(pattern));
                let (ed2, pattern) = (ed.clone(), pattern.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_window_title(&pattern);
                    render_window_titles(&ed2);
                });
                row.add_suffix(&rm);
                titles_box.append(&row);
            }
        },
    );
    ed.refresh_usage_limit();
}

pub(super) fn commit_pending_window_title(ed: &Rc<Editor>) -> bool {
    if !ed.add_window_title.is_sensitive() {
        return true;
    }
    let text = ed.add_window_title.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    let res = ed.draft.borrow_mut().add_window_title(&text);
    match res {
        Ok(()) => {
            ed.add_window_title.set_text("");
            ed.window_title_error.clear();
            render_window_titles(ed);
            true
        }
        Err(e) => {
            ed.window_title_error.set(&e);
            false
        }
    }
}

pub(super) fn build_window_title_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let add_window_title = ed.add_window_title.clone();
    add_window_title.set_sensitive(caps.window_titles);
    ed.window_title_error.clear_on_changed(&add_window_title);
    {
        let ed = ed.clone();
        add_window_title.connect_apply(move |_| {
            commit_pending_window_title(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_window_title.connect_entry_activated(move |_| {
            commit_pending_window_title(&ed);
        });
    }
    ed.window_titles_group.add(&add_window_title);
    ed.window_titles_group.add(ed.window_title_error.widget());
    ed.window_titles_group.add(&ed.window_titles);
    render_window_titles(ed);
}

#[cfg(test)]
mod tests;
