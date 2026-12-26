//! The parts of the block editor for websites, apps and other rules.

use std::cell::Cell;
use std::rc::Rc;
use std::slice;

use adw::prelude::*;
use deepwork_core::protocol::Capabilities;
use gtk::AccessibleAnnouncementPriority as Priority;

use super::draft::{BlockDraft, Rules, why_browser_only};
use super::{Editor, boxed_list};
use crate::a11y;
use crate::apps::describe_rule;
use crate::util::{
    Debounce, FormError, ask, decorative_gicon, decorative_icon, focus_listbox, glib_escape,
    has_focus_within, icon_button_labeled, pill, plural, rebuild_listbox, set_control_name,
    set_row_key, spawn, wire_search_escape,
};

mod apps;
mod import;
mod texts;

use texts::{add_title, allow_only_texts, description, format_count, group_title, title};

/// How many rules of a long list are shown at first.
const PAGE_SIZE: usize = 100;

/// The part of the editor for one kind of rules.
pub(super) struct RuleList {
    /// URL patterns and their exceptions are in the same one.
    pub(super) group: adw::PreferencesGroup,
    /// Where new rules are typed.
    pub(super) entry: adw::EntryRow,
    pub(super) error: FormError,
    list: gtk::ListBox,
    /// For long lists, which show their newest rules only.
    search: Option<gtk::SearchEntry>,
    limit: Cell<usize>,
    announcement: Debounce,
}

impl RuleList {
    pub(super) fn all() -> [Self; 6] {
        let patterns = adw::PreferencesGroup::new();
        Rules::ALL.map(|kind| {
            let entry = adw::EntryRow::builder().show_apply_button(true).build();
            let is_long = matches!(kind, Rules::Sites | Rules::Exceptions);
            Self {
                group: match kind {
                    Rules::UrlPatterns | Rules::UrlPatternExceptions => patterns.clone(),
                    _ => adw::PreferencesGroup::new(),
                },
                error: FormError::new(&entry),
                entry,
                list: boxed_list(title(kind, false)),
                search: is_long.then(|| {
                    let search = gtk::SearchEntry::builder().hexpand(true).margin_top(12);
                    search.build()
                }),
                limit: Cell::new(if is_long { PAGE_SIZE } else { usize::MAX }),
                announcement: Debounce::new(300),
            }
        })
    }

    fn query(&self) -> String {
        let text = self.search.as_ref().map(gtk::SearchEntry::text);
        text.unwrap_or_default().trim().into()
    }

    fn show_first_page(&self) {
        if self.search.is_some() {
            self.limit.set(PAGE_SIZE);
        }
    }

    pub(super) fn cancel_announcement(&self) {
        self.announcement.cancel();
    }
}

/// The rules that match a search, the newest first, as far as they are shown.
#[derive(Debug, PartialEq, Eq)]
struct Page<'a> {
    matched: usize,
    shown: Vec<&'a str>,
}

impl<'a> Page<'a> {
    fn new(rules: &'a [String], query: &str, limit: usize) -> Self {
        let query = &query.to_lowercase();
        let matches = |rule: &&String| query.is_empty() || rule.to_lowercase().contains(query);
        let mut matched = rules.iter().rev().filter(matches).map(String::as_str);
        let shown: Vec<_> = matched.by_ref().take(limit).collect();
        Self {
            matched: shown.len() + matched.count(),
            shown,
        }
    }
}

fn is_shown(kind: Rules, draft: &BlockDraft, caps: &Capabilities) -> bool {
    match kind {
        Rules::Exceptions => draft.should_show_exceptions(),
        Rules::WindowTitles => caps.window_titles || !draft.rules(kind).is_empty(),
        _ => true,
    }
}

/// Shows the group of `kind` only if it is of use.
pub(super) fn update_visibility(ed: &Editor, kind: Rules) {
    let RuleList {
        group,
        entry,
        error,
        ..
    } = ed.rules(kind);
    let is_shown = is_shown(kind, &ed.draft.borrow(), &ed.ctx.store.capabilities());
    group.set_visible(is_shown);
    if !is_shown {
        if !entry.text().is_empty() {
            entry.set_text("");
        }
        error.clear();
    }
}

pub(super) fn render(ed: &Rc<Editor>, kind: Rules) {
    let this = ed.rules(kind);
    let (caps, query) = (ed.ctx.store.capabilities(), this.query());
    let draft = ed.draft.borrow();
    let (rules, allow_only) = (draft.rules(kind), draft.is_allow_only(kind));
    let title = title(kind, allow_only);
    if let Some(search) = &this.search {
        search.set_visible(!rules.is_empty());
        let label = format!("Search {}", title.to_lowercase());
        search.set_placeholder_text(Some(&label));
        a11y::set_label(search, &label);
        if rules.is_empty() {
            this.show_first_page();
            if !search.text().is_empty() {
                search.set_text("");
            }
        }
    }

    let page = Page::new(rules, &query, this.limit.get());
    this.group
        .set_title(&if query.is_empty() || rules.is_empty() {
            let count = match kind {
                Rules::UrlPatterns | Rules::UrlPatternExceptions => {
                    let config = &draft.config;
                    config.url_patterns.len() + config.url_pattern_exceptions.len()
                }
                _ => rules.len(),
            };
            group_title(kind, allow_only, count)
        } else {
            let [matched, total] = [page.matched, rules.len()].map(format_count);
            format!("{title} ({matched} of {total})")
        });
    // Otherwise it says why this isn't possible.
    if this.group.is_sensitive() {
        this.group
            .set_description(Some(&description(kind, &draft, &caps)));
    }
    a11y::set_label(&this.list, title);
    this.entry.set_title(add_title(kind, allow_only, &caps));
    let can_add = draft.can_add(kind) && (kind != Rules::WindowTitles || caps.window_titles);
    this.entry.set_sensitive(can_add);
    match kind {
        Rules::Sites => ed
            .import_sites
            .set_sensitive(can_add && ed.import.borrow().is_none()),
        Rules::Apps => ed.choose_app.set_sensitive(can_add),
        _ => {}
    }

    let neighbor = match kind {
        Rules::UrlPatternExceptions => Rules::UrlPatterns,
        Rules::WindowTitles => Rules::Apps,
        _ => Rules::Sites,
    };
    let entries = [kind, neighbor, Rules::Sites].map(|kind| &ed.rules(kind).entry);
    let mut fallbacks: Vec<&gtk::Widget> = entries.map(|entry| entry.upcast_ref()).to_vec();
    if let Some(search) = &this.search {
        fallbacks.insert(0, search.upcast_ref());
    }
    let (fixed, with_exceptions) = (draft.fixed_keys(kind), draft.sites_with_path_exceptions());
    rebuild_listbox(&this.list, &fallbacks, |list| {
        list.set_visible(!rules.is_empty());
        update_visibility(ed, kind);
        if !rules.is_empty() && page.matched == 0 {
            list.append(&empty_row(title, &query));
        }
        for rule in &page.shown {
            let note = match kind {
                Rules::Sites => why_browser_only(rule, &with_exceptions),
                Rules::Exceptions if rule.contains('/') => {
                    Some("Path exception — enforced in supported browsers only")
                }
                _ => None,
            };
            let row = rule_row(ed, kind, rule, note);
            row.1.set_sensitive(!fixed.contains(&kind.key(rule)));
            list.append(&row.0);
        }
        if page.shown.len() < page.matched {
            list.append(&more_row(ed, kind, &page));
        }
        if kind == Rules::Sites && rules.len() > 10 && fixed.is_empty() {
            list.append(&remove_all_row(ed));
        }
    });
    drop(draft);
    ed.refresh_usage_limit();
}

fn empty_row(title: &str, query: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(format!("No matching {}", title.to_lowercase()))
        .subtitle(format!("No entries match “{}”", glib_escape(query)))
        .activatable(false)
        .build();
    set_row_key(&row, "__empty__");
    row.add_css_class("muted-text");
    row
}

/// The row for `rule`, and the button that removes it.
fn rule_row(
    ed: &Rc<Editor>,
    kind: Rules,
    rule: &str,
    browser_only: Option<&str>,
) -> (adw::ActionRow, gtk::Button) {
    let (name, icon) = match kind {
        Rules::Apps => {
            let (name, icon) = describe_rule(rule, &ed.installed.borrow());
            let fallback = "application-x-executable-symbolic";
            (name, decorative_gicon(icon.as_ref(), fallback, 24))
        }
        _ => {
            let icon = match kind {
                Rules::UrlPatterns => "edit-find-symbolic",
                Rules::UrlPatternExceptions => "object-select-symbolic",
                Rules::WindowTitles => "window-new-symbolic",
                _ => "dw-globe-symbolic",
            };
            (rule.into(), decorative_icon(icon))
        }
    };
    let row = adw::ActionRow::builder().title(glib_escape(&name)).build();
    set_row_key(&row, rule);
    row.add_prefix(&icon);
    let subtitle = match kind {
        Rules::UrlPatterns => "Blocked in companion browser extension".into(),
        Rules::UrlPatternExceptions => "Exception — overrides matching URL patterns".into(),
        Rules::Apps if name != rule => glib_escape(rule),
        _ => browser_only.unwrap_or_default().into(),
    };
    if !subtitle.is_empty() {
        row.set_subtitle(&subtitle);
    }
    if browser_only.is_some() {
        row.add_suffix(&pill("Browser-only", ""));
    }
    let label = format!("Remove {} {name}", kind.nouns()[0]);
    let remove = icon_button_labeled("user-trash-symbolic", "Remove", &label);
    set_control_name(&remove, "remove");
    remove.connect_clicked(with!([ed, rule = rule.to_string()], move |_| {
        ed.draft.borrow_mut().remove(kind, slice::from_ref(&rule));
        render_changed(&ed, kind);
    }));
    row.add_suffix(&remove);
    (row, remove)
}

/// Shows changed rules, and others that say something about them.
fn render_changed(ed: &Rc<Editor>, kind: Rules) {
    render(ed, kind);
    if kind == Rules::Exceptions {
        render(ed, Rules::Sites);
    }
}

fn more_row(ed: &Rc<Editor>, kind: Rules, page: &Page) -> adw::ButtonRow {
    let (shown, matched) = (page.shown.len(), page.matched);
    let left = matched - shown;
    let [next, remaining] = [left.min(PAGE_SIZE), left].map(format_count);
    let row = adw::ButtonRow::builder()
        .title(format!("Show {next} more ({remaining} remaining)"))
        .build();
    set_row_key(&row, "__more__");
    row.connect_activated(with!([ed], move |row| {
        let (had_focus, first_new) = (has_focus_within(row), row.index());
        let this = ed.rules(kind);
        this.limit.set(shown + PAGE_SIZE);
        render(&ed, kind);
        let shown = (shown + PAGE_SIZE).min(matched);
        ed.ctx
            .announce(&says_shown(kind, false, shown, matched), Priority::Medium);
        if had_focus {
            let search = this.search.iter().map(|search| search.upcast_ref());
            let fallbacks: Vec<_> = [this.entry.upcast_ref()]
                .into_iter()
                .chain(search)
                .collect();
            focus_listbox(&this.list, None, first_new, &fallbacks);
        }
    }));
    row
}

/// What to say when `shown` of `total` rules are there.
fn says_shown(kind: Rules, allow_only: bool, shown: usize, total: usize) -> String {
    let what = noun(kind, allow_only, total);
    let [shown, count] = [shown, total].map(format_count);
    if shown == count {
        format!("Showing all {count} {what}")
    } else {
        format!("Showing {shown} of {count} {what}")
    }
}

/// What to say when a search found `matched` of `total` rules.
fn says_found(kind: Rules, allow_only: bool, matched: usize, total: usize) -> String {
    let what = noun(kind, allow_only, matched);
    let count = match matched {
        0 => "No".into(),
        _ => format_count(matched),
    };
    format!("{count} matching {what} out of {}", format_count(total))
}

fn noun(kind: Rules, allow_only: bool, count: usize) -> String {
    let allowed = if allow_only { "allowed " } else { "" };
    format!("{allowed}{}", kind.nouns()[usize::from(count != 1)])
}

fn announce_search(ed: &Editor, kind: Rules) {
    let query = ed.rules(kind).query();
    let draft = ed.draft.borrow();
    let (rules, allow_only) = (draft.rules(kind), draft.is_allow_only(kind));
    let text = match rules.len() {
        0 => return,
        total if query.is_empty() => says_shown(kind, allow_only, total, total),
        total => {
            let matched = Page::new(rules, &query, 0).matched;
            says_found(kind, allow_only, matched, total)
        }
    };
    ed.ctx.announce(&text, Priority::Medium);
}

async fn remove_all_websites(ed: Rc<Editor>) {
    let count = ed.draft.borrow().config.websites.len();
    let text = format!(
        "This will remove {} from this block. You can still cancel by leaving the editor without saving.",
        plural(count, "website", "websites")
    );
    let (heading, answers) = ("Remove all websites?", ["Cancel", "Remove All"]);
    let this = ed.rules(Rules::Sites);
    if ask(
        &ed.ctx.window,
        heading,
        &text,
        answers,
        &widgets![this.entry],
    )
    .await
    {
        ed.draft.borrow_mut().clear_sites();
        render(&ed, Rules::Sites);
    }
}

fn remove_all_row(ed: &Rc<Editor>) -> adw::ButtonRow {
    let row = adw::ButtonRow::builder()
        .title("Remove All Websites")
        .start_icon_name("edit-clear-all-symbolic")
        .build();
    set_row_key(&row, "__clear__");
    row.add_css_class("destructive-action");
    row.connect_activated(with!([ed], move |_| spawn(remove_all_websites(ed.clone()))));
    row
}

/// Adds what was typed, if anything. Returns whether that worked.
pub(super) fn commit(ed: &Rc<Editor>, kind: Rules) -> bool {
    let RuleList { entry, error, .. } = ed.rules(kind);
    let text = entry.text().trim().to_string();
    if text.is_empty() || !entry.get_sensitive() {
        return true;
    }
    let result = {
        let mut draft = ed.draft.borrow_mut();
        apps::resolve(kind, &draft, text).and_then(|text| draft.add(kind, &text))
    };
    match result {
        Ok(()) => {
            entry.set_text("");
            error.clear();
            render_changed(ed, kind);
            true
        }
        Err(why) => {
            error.set_for(entry, &why);
            false
        }
    }
}

/// The switch between a list of what's blocked and one of what's allowed.
fn allow_only_row(ed: &Rc<Editor>, kind: Rules, caps: &Capabilities) -> adw::SwitchRow {
    let draft = ed.draft.borrow();
    let is_on = draft.is_allow_only(kind);
    let is_possible = is_on
        || match kind {
            Rules::Apps => caps.app_allowlist,
            _ => caps.website_allowlist,
        };
    let (title, subtitle) = allow_only_texts(kind, caps);
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .active(is_on)
        .sensitive(!draft.locked && is_possible)
        .visible(is_possible)
        .build();
    row.connect_active_notify(with!([ed], move |row| {
        let this = ed.rules(kind);
        let mut typed = this.entry.text().to_string();
        let changed = ed
            .draft
            .borrow_mut()
            .set_allow_only(kind, row.is_active(), &mut typed);
        if changed {
            this.entry.set_text(&typed);
            this.error.clear();
            this.show_first_page();
            render(&ed, kind);
            update_visibility(&ed, Rules::Exceptions);
        }
    }));
    row
}

pub(super) fn build(ed: &Rc<Editor>, caps: &Capabilities) {
    for kind in Rules::ALL {
        let this = ed.rules(kind);
        let group = &this.group;
        if matches!(kind, Rules::Sites | Rules::Apps) {
            group.add(&allow_only_row(ed, kind, caps));
        }
        this.error.clear_on_changed(&this.entry);
        let add = with!([ed], move |_: &adw::EntryRow| {
            commit(&ed, kind);
        });
        this.entry.connect_apply(add.clone());
        this.entry.connect_entry_activated(add);
        group.add(&this.entry);
        group.add(this.error.widget());
        if kind == Rules::Sites {
            group.add(ed.site_status.widget());
        }
        if let Some(search) = &this.search {
            let name = if kind == Rules::Sites {
                "sites"
            } else {
                "exceptions"
            };
            set_control_name(search, &format!("{name}-search"));
            wire_search_escape(search, || {});
            search.connect_search_changed(with!([ed], move |_| {
                let this = ed.rules(kind);
                this.show_first_page();
                render(&ed, kind);
                let announce = weak!([ed], || announce_search(&ed, kind));
                this.announcement.run(announce);
            }));
            group.add(search);
        }
        group.add(&this.list);
    }
    let (import, choose) = (&ed.import_sites, &ed.choose_app);
    import.connect_clicked(with!([ed], move |_| import::import_sites(&ed)));
    choose.connect_clicked(with!([ed], move |_| apps::choose(&ed)));
    for (kind, button) in [(Rules::Sites, import), (Rules::Apps, choose)] {
        button.add_css_class("flat");
        ed.rules(kind).group.set_header_suffix(Some(button));
    }
    Rules::ALL.iter().for_each(|kind| render(ed, *kind));
}

#[cfg(test)]
mod tests;
