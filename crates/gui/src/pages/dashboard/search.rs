//! The search for blocks on the Focus page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::BlockStatus;
use gtk::AccessibleAnnouncementPriority::Medium;
use gtk::{AccessibleRole, Align, Justification};

use crate::a11y;
use crate::announce::{Announcer, announce_widget};
use crate::util::{
    Margins, decorative_icon, has_focus_within, set_control_name, set_visible_with_fallback,
    text_button, vbox,
};
use crate::window::Ctx;

use super::focus::Landmarks;
use super::state::block_matches_search;

pub(super) fn filter_blocks<'a>(blocks: &[&'a BlockStatus], query: &str) -> Vec<&'a BlockStatus> {
    let matches = |b: &&BlockStatus| block_matches_search(&b.config, query);
    blocks.iter().copied().filter(matches).collect()
}

pub(super) fn can_activate_focus_search(
    online: bool,
    current_page: &str,
    nav_tag: Option<&str>,
    search_btn_visible: bool,
) -> bool {
    online && current_page == "focus" && nav_tag == Some("list") && search_btn_visible
}

#[derive(Clone)]
pub(super) struct SearchController {
    pub(super) button: gtk::ToggleButton,
    pub(super) bar: gtk::SearchBar,
    pub(super) entry: gtk::SearchEntry,
    /// Shown when no block matches.
    pub(super) empty: gtk::Box,
    empty_text: gtk::Label,
    clear: gtk::Button,
    announcer: Rc<RefCell<Announcer>>,
}

impl SearchController {
    pub(super) fn new() -> Self {
        let button = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Search blocks (Ctrl+F)")
            .valign(Align::Center)
            .visible(false)
            .build();
        button.add_css_class("flat");
        a11y::set_label(&button, "Search blocks");
        set_control_name(&button, "search-blocks");

        let entry = gtk::SearchEntry::builder()
            .placeholder_text("Search blocks by name, website, app, or list…")
            .hexpand(true)
            .search_delay(0)
            .build();
        a11y::set_label(&entry, "Search blocks");
        set_control_name(&entry, "focus-search-entry");

        let bar = gtk::SearchBar::builder()
            .child(&entry)
            .show_close_button(false)
            .build();
        bar.connect_entry(&entry);
        let bind = |property| button.bind_property("active", &bar, property).sync_create();
        bind("search-mode-enabled").bidirectional().build();
        bind("visible").build();

        let empty = vbox(8)
            .halign(Align::Center)
            .margins(24, 16)
            .visible(false)
            .accessible_role(AccessibleRole::Status)
            .build();
        let icon = decorative_icon("edit-find-symbolic");
        icon.set_pixel_size(32);
        icon.add_css_class("dimmed");
        let title = gtk::Label::builder()
            .label("No matching blocks")
            .css_classes(["title-4"]);
        let empty_text = gtk::Label::builder()
            .wrap(true)
            .justify(Justification::Center)
            .css_classes(["muted-text"])
            .build();
        let clear = text_button("Clear search", &["pill"]);
        clear.set_halign(Align::Center);
        clear.set_margin_top(6);
        set_control_name(&clear, "clear-search");
        append!(empty; icon, title.build(), empty_text, clear);

        let announcer = Rc::default();
        Self {
            button,
            bar,
            entry,
            empty,
            empty_text,
            clear,
            announcer,
        }
    }

    pub(super) fn sync_availability(&self, has_blocks: bool, fallbacks: &[&gtk::Widget]) {
        set_visible_with_fallback(&self.button, has_blocks, fallbacks);
        if !has_blocks && self.bar.is_search_mode() {
            self.bar.set_search_mode(false);
        }
    }

    /// Show that none of some blocks matches the search; `matches` counts them.
    pub(super) fn sync_empty_state(
        &self,
        has_blocks: bool,
        matches: usize,
        fallbacks: &[&gtk::Widget],
    ) {
        let query = self.entry.text();
        let empty = has_blocks && matches == 0 && !query.trim().is_empty();
        let text = format!(
            "No blocks match “{}”. Try another name, website, app, or filter list.",
            query.trim()
        );
        if empty {
            self.empty_text.set_label(&text);
        }
        set_visible_with_fallback(&self.empty, empty, fallbacks);
        let state = if empty { "empty" } else { "non_empty" };
        let changed = self
            .announcer
            .borrow_mut()
            .check_change("search_empty", state, empty);
        if changed && empty {
            announce_widget(&self.empty, &text, Medium);
        }
    }

    pub(super) fn connect(&self, ctx: &Rc<Ctx>, page: &Landmarks, on_change: impl Fn() + 'static) {
        self.entry.connect_changed(move |_| on_change());
        self.bar
            .connect_search_mode_enabled_notify(with!([this = self, page], move |bar| {
                if bar.is_search_mode() {
                    this.entry.grab_focus();
                    return;
                }
                let had_focus = has_focus_within(&this.bar) || has_focus_within(&this.empty);
                if !this.entry.text().is_empty() {
                    this.entry.set_text("");
                }
                if had_focus {
                    page.focus_others();
                }
            }));
        self.clear
            .connect_clicked(with!([this = self, page], move |_| {
                this.entry.set_text("");
                this.bar.set_search_mode(false);
                page.focus_others();
            }));
        let activate = with!([this = self, ctx], move |_: &_, _: &_, _: Option<&_>| {
            let tag = ctx.blocks_nav.visible_page().and_then(|p| p.tag());
            let visible = this.button.get_visible();
            let page = ctx.current_page();
            if can_activate_focus_search(ctx.store.online(), &page, tag.as_deref(), visible) {
                this.bar.set_search_mode(true);
                this.entry.grab_focus();
                this.entry.select_region(0, -1);
            }
        });
        let action = gtk::gio::ActionEntry::builder("focus-search")
            .activate(activate)
            .build();
        ctx.window.add_action_entries([action]);
    }
}
