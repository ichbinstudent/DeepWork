//! Website and website exception controls for the block editor.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::model::{WebsiteMode, is_path_or_wildcard_rule};
use deepwork_core::protocol::{Capabilities, WebsiteAllowlistCoverage};
use gtk::glib;

use super::import::import_sites;
use super::platform_label;
use crate::a11y;
use crate::editor::Editor;
use crate::util::{
    decorative_icon, focus_listbox, has_focus_within, icon_button_labeled, pill, plural,
    present_alert_dialog_with_focus, rebuild_listbox, set_control_name, set_row_key,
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

fn announce_domain_search_results(ed: &Editor, kind: DomainListKind) {
    kind.debounce(ed).borrow_mut().take();
    let query = kind.search(ed).text();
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
    let msg = format_domain_search_announcement(matched, total, singular, plural_noun, filtering);
    ed.ctx
        .announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
}

fn schedule_domain_announce(ed: &Rc<Editor>, kind: DomainListKind) {
    if let Some(id) = kind.debounce(ed).borrow_mut().take() {
        id.remove();
    }
    let ed_weak = Rc::downgrade(ed);
    let id = glib::timeout_add_local_once(SEARCH_ANNOUNCE_DEBOUNCE, move || {
        if let Some(ed) = ed_weak.upgrade() {
            announce_domain_search_results(&ed, kind);
        }
    });
    *kind.debounce(ed).borrow_mut() = Some(id);
}

fn browser_only_allowlist_description(caps: &Capabilities, os: &str) -> String {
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

pub(super) fn website_group_description(mode: WebsiteMode, caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match mode {
        WebsiteMode::Block => "Blocked in every browser. Subdomains are included.".to_string(),
        WebsiteMode::Allow => match caps.website_allowlist_coverage() {
            WebsiteAllowlistCoverage::Full => {
                "Every other website is blocked while the block is on. Subdomains are included; \
                 websites of filter lists stay blocked."
                    .to_string()
            }
            WebsiteAllowlistCoverage::BrowserOnly => browser_only_allowlist_description(caps, os),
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

pub(super) fn website_group_description_for_rules(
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

pub(super) fn allow_only_subtitle(caps: &Capabilities) -> String {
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

pub(in crate::editor) fn update_exceptions_visibility(ed: &Editor) {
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

struct DomainRowData {
    domain: String,
    removable: bool,
    browser_reason: Option<&'static str>,
}

struct DomainListSnapshot {
    total: usize,
    matched: usize,
    remaining: usize,
    filtering: bool,
    visible: Vec<DomainRowData>,
}

fn collect_domain_page(
    ed: &Editor,
    kind: DomainListKind,
    query: &str,
    limit: usize,
) -> DomainListSnapshot {
    let draft = ed.draft.borrow();
    let items = match kind {
        DomainListKind::Sites => &draft.config.websites,
        DomainListKind::Exceptions => &draft.config.website_exceptions,
    };
    let page = filter_and_paginate(items, query, limit);
    let visible = page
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
            DomainRowData {
                domain: domain.to_string(),
                removable,
                browser_reason,
            }
        })
        .collect();
    DomainListSnapshot {
        total: page.total,
        matched: page.matched,
        remaining: page.remaining,
        filtering: page.filtering,
        visible,
    }
}

fn build_empty_search_row(empty_title: &str, trimmed_query: &str) -> adw::ActionRow {
    let empty = adw::ActionRow::builder()
        .title(empty_title)
        .subtitle(format!(
            "No entries match “{}”",
            glib::markup_escape_text(trimmed_query)
        ))
        .activatable(false)
        .build();
    set_row_key(&empty, "__empty__");
    empty.add_css_class("muted-text");
    empty
}

fn build_domain_row(
    ed: &Rc<Editor>,
    kind: DomainListKind,
    remove_label_prefix: &str,
    entry: DomainRowData,
) -> adw::ActionRow {
    let DomainRowData {
        domain,
        removable,
        browser_reason,
    } = entry;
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
        &format!("{remove_label_prefix} {domain}"),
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
    row
}

fn restore_show_more_focus(ed: &Editor, kind: DomainListKind, first_new_index: i32) {
    focus_listbox(
        kind.listbox(ed),
        None,
        first_new_index,
        &[
            kind.add_entry(ed).upcast_ref(),
            kind.search(ed).upcast_ref(),
        ],
    );
}

fn build_show_more_row(
    ed: &Rc<Editor>,
    kind: DomainListKind,
    remaining: usize,
    matched: usize,
    nouns: (&'static str, &'static str),
) -> adw::ButtonRow {
    let more = adw::ButtonRow::builder()
        .title(format_show_more_label(remaining))
        .build();
    set_row_key(&more, "__more__");
    let ed2 = ed.clone();
    let (singular, plural_noun) = nouns;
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
            restore_show_more_focus(&ed2, kind, first_new_index);
        }
    });
    more
}

fn confirm_remove_all_websites(ed: &Rc<Editor>) {
    let count = ed.draft.borrow().config.websites.len();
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
    let ed2 = ed.clone();
    let fallbacks: [&gtk::Widget; 2] = [ed.add_site.upcast_ref(), ed.sites_search.upcast_ref()];
    present_alert_dialog_with_focus(&d, &ed.ctx.window, &fallbacks, move |r| {
        if r == "remove" {
            ed2.draft.borrow_mut().clear_sites();
            ed2.sites_limit.set(PAGE_SIZE);
            render_sites(&ed2);
        }
    });
}

fn build_remove_all_row(ed: &Rc<Editor>) -> adw::ButtonRow {
    let clear = adw::ButtonRow::builder()
        .title("Remove All Websites")
        .start_icon_name("edit-clear-all-symbolic")
        .build();
    set_row_key(&clear, "__clear__");
    clear.add_css_class("destructive-action");
    let ed2 = ed.clone();
    clear.connect_activated(move |_| confirm_remove_all_websites(&ed2));
    clear
}

fn render_domain_list(ed: &Rc<Editor>, spec: DomainListRenderSpec) {
    let kind = spec.kind;
    let search = kind.search(ed);
    let limit_cell = kind.limit(ed);
    let query = search.text().to_string();
    let limit = limit_cell.get().max(PAGE_SIZE);
    let snapshot = collect_domain_page(ed, kind, &query, limit);
    search.set_visible(snapshot.total > 0);
    if snapshot.total == 0 {
        limit_cell.set(PAGE_SIZE);
        if !search.text().is_empty() {
            search.set_text("");
        }
    }
    kind.group(ed).set_title(&format_group_title(
        spec.title,
        snapshot.matched,
        snapshot.total,
        snapshot.filtering,
    ));
    update_exceptions_visibility(ed);
    let trimmed_query = query.trim().to_string();
    let add_entry = kind.add_entry(ed);
    let show_clear = matches!(kind, DomainListKind::Sites) && snapshot.total > 10 && spec.can_clear;
    rebuild_listbox(
        kind.listbox(ed),
        &[search.upcast_ref(), add_entry.upcast_ref()],
        |list_box| {
            list_box.set_visible(snapshot.total > 0);
            if snapshot.total > 0 && snapshot.filtering && snapshot.visible.is_empty() {
                list_box.append(&build_empty_search_row(spec.empty_title, &trimmed_query));
            }
            for entry in snapshot.visible {
                list_box.append(&build_domain_row(ed, kind, spec.remove_label_prefix, entry));
            }
            if snapshot.remaining > 0 {
                list_box.append(&build_show_more_row(
                    ed,
                    kind,
                    snapshot.remaining,
                    snapshot.matched,
                    spec.show_more_nouns,
                ));
            }
            if show_clear {
                list_box.append(&build_remove_all_row(ed));
            }
        },
    );
    ed.refresh_usage_limit();
}

pub(super) fn render_sites(ed: &Rc<Editor>) {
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

pub(super) fn render_exceptions(ed: &Rc<Editor>) {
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

pub(in crate::editor) fn commit_pending_site(ed: &Rc<Editor>) -> bool {
    commit_pending_domain(ed, DomainListKind::Sites)
}

pub(in crate::editor) fn commit_pending_exception(ed: &Rc<Editor>) -> bool {
    if !ed.draft.borrow().should_show_exceptions() {
        return true;
    }
    commit_pending_domain(ed, DomainListKind::Exceptions)
}

pub(in crate::editor) fn build_website_group(ed: &Rc<Editor>, caps: &Capabilities) {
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
