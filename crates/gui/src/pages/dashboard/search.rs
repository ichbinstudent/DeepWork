//! Search bar, empty-search state, and `win.focus-search` wiring for the Focus page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::BlockStatus;

use crate::a11y;
use crate::announce::{Announcer, announce_widget};
use crate::util::{
    focus_listbox, has_focus_within, set_control_name, set_visible_with_fallback, text_button,
};
use crate::window::Ctx;

use super::state::block_matches_search;

pub(super) fn filter_blocks<'a>(blocks: &[&'a BlockStatus], query: &str) -> Vec<&'a BlockStatus> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        blocks.to_vec()
    } else {
        blocks
            .iter()
            .copied()
            .filter(|b| block_matches_search(&b.config, trimmed))
            .collect()
    }
}

pub(super) fn should_show_search_empty(
    has_blocks: bool,
    query: &str,
    filtered_count: usize,
) -> bool {
    has_blocks && !query.trim().is_empty() && filtered_count == 0
}

pub(super) fn search_empty_description(trimmed_query: &str) -> String {
    format!("No blocks match “{trimmed_query}”. Try another name, website, app, or filter list.")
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
    pub(super) search_btn: gtk::ToggleButton,
    pub(super) search_bar: gtk::SearchBar,
    pub(super) search_entry: gtk::SearchEntry,
    pub(super) search_empty: gtk::Box,
    search_empty_desc: gtk::Label,
    clear_search_btn: gtk::Button,
    announcer: Rc<RefCell<Announcer>>,
}

impl SearchController {
    pub(super) fn new() -> Self {
        let search_btn = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Search blocks (Ctrl+F)")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        search_btn.add_css_class("flat");
        a11y::set_label(&search_btn, "Search blocks");
        set_control_name(&search_btn, "search-blocks");

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Search blocks by name, website, app, or list…")
            .hexpand(true)
            .search_delay(0)
            .build();
        a11y::set_label(&search_entry, "Search blocks");
        set_control_name(&search_entry, "focus-search-entry");

        let search_bar = gtk::SearchBar::builder()
            .child(&search_entry)
            .show_close_button(false)
            .build();
        search_bar.connect_entry(&search_entry);
        search_btn
            .bind_property("active", &search_bar, "search-mode-enabled")
            .bidirectional()
            .sync_create()
            .build();
        search_btn
            .bind_property("active", &search_bar, "visible")
            .sync_create()
            .build();

        let search_empty = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(16)
            .margin_end(16)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Status)
            .build();
        let empty_icon = gtk::Image::builder()
            .icon_name("edit-find-symbolic")
            .accessible_role(gtk::AccessibleRole::Presentation)
            .pixel_size(32)
            .build();
        empty_icon.add_css_class("dimmed");
        let empty_title = gtk::Label::builder()
            .label("No matching blocks")
            .css_classes(["title-4"])
            .build();
        let search_empty_desc = gtk::Label::builder()
            .label("Try another name, website, app, or filter list.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["muted-text"])
            .build();
        let clear_search_btn = text_button("Clear search", &["pill"]);
        clear_search_btn.set_halign(gtk::Align::Center);
        clear_search_btn.set_margin_top(6);
        set_control_name(&clear_search_btn, "clear-search");
        search_empty.append(&empty_icon);
        search_empty.append(&empty_title);
        search_empty.append(&search_empty_desc);
        search_empty.append(&clear_search_btn);

        Self {
            search_btn,
            search_bar,
            search_entry,
            search_empty,
            search_empty_desc,
            clear_search_btn,
            announcer: Rc::new(RefCell::new(Announcer::new())),
        }
    }

    pub(super) fn query(&self) -> gtk::glib::GString {
        self.search_entry.text()
    }

    pub(super) fn sync_availability(&self, has_blocks: bool, fallbacks: &[&gtk::Widget]) {
        set_visible_with_fallback(&self.search_btn, has_blocks, fallbacks);
        if !has_blocks && self.search_bar.is_search_mode() {
            self.search_bar.set_search_mode(false);
        }
    }

    pub(super) fn sync_empty_state(
        &self,
        show_empty: bool,
        trimmed_query: &str,
        fallbacks: &[&gtk::Widget],
    ) {
        let desc = if show_empty {
            let desc = search_empty_description(trimmed_query);
            self.search_empty_desc.set_label(&desc);
            Some(desc)
        } else {
            None
        };
        set_visible_with_fallback(&self.search_empty, show_empty, fallbacks);
        let state = if show_empty { "empty" } else { "non_empty" };
        if self
            .announcer
            .borrow_mut()
            .check_change("search_empty", state, show_empty)
            && let Some(desc) = desc
        {
            announce_widget(
                &self.search_empty,
                &desc,
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        }
    }

    pub(super) fn connect_signals<F>(
        &self,
        ctx: &Rc<Ctx>,
        others_list: &gtk::ListBox,
        running_list: &gtk::ListBox,
        create_btn: &gtk::Button,
        new_btn: &gtk::Button,
        on_query_changed: F,
    ) where
        F: Fn(&Rc<Ctx>, &[&BlockStatus], &[&BlockStatus], f64) + 'static,
    {
        self.connect_entry_changed(ctx, on_query_changed);
        self.connect_search_mode_notify(others_list, running_list, create_btn, new_btn);
        self.connect_clear_button(others_list, running_list, create_btn, new_btn);
        self.register_focus_search_action(ctx);
    }

    fn connect_entry_changed<F>(&self, ctx: &Rc<Ctx>, on_query_changed: F)
    where
        F: Fn(&Rc<Ctx>, &[&BlockStatus], &[&BlockStatus], f64) + 'static,
    {
        let ctx_search = ctx.clone();
        self.search_entry.connect_changed(move |_| {
            let Some(s) = ctx_search.store.status() else {
                return;
            };
            let now = deepwork_core::now();
            let active: Vec<&BlockStatus> = s.blocks.iter().filter(|b| b.active).collect();
            let idle: Vec<&BlockStatus> = s.blocks.iter().filter(|b| !b.active).collect();
            on_query_changed(&ctx_search, &active, &idle, now);
        });
    }

    fn connect_search_mode_notify(
        &self,
        others_list: &gtk::ListBox,
        running_list: &gtk::ListBox,
        create_btn: &gtk::Button,
        new_btn: &gtk::Button,
    ) {
        let search = self.clone();
        let others_list = others_list.clone();
        let running_list = running_list.clone();
        let create_btn = create_btn.clone();
        let new_btn = new_btn.clone();
        self.search_bar
            .connect_search_mode_enabled_notify(move |bar| {
                if bar.is_search_mode() {
                    search.search_entry.grab_focus();
                } else {
                    let focus_in_search = has_focus_within(&search.search_bar)
                        || has_focus_within(&search.search_empty);
                    if !search.search_entry.text().is_empty() {
                        search.search_entry.set_text("");
                    }
                    if focus_in_search {
                        let fallbacks: [&gtk::Widget; 4] = [
                            running_list.upcast_ref(),
                            search.search_btn.upcast_ref(),
                            create_btn.upcast_ref(),
                            new_btn.upcast_ref(),
                        ];
                        focus_listbox(&others_list, None, 0, &fallbacks);
                    }
                }
            });
    }

    fn connect_clear_button(
        &self,
        others_list: &gtk::ListBox,
        running_list: &gtk::ListBox,
        create_btn: &gtk::Button,
        new_btn: &gtk::Button,
    ) {
        let search = self.clone();
        let others_list = others_list.clone();
        let running_list = running_list.clone();
        let create_btn = create_btn.clone();
        let new_btn = new_btn.clone();
        self.clear_search_btn.connect_clicked(move |_| {
            search.search_entry.set_text("");
            search.search_bar.set_search_mode(false);
            let fallbacks: [&gtk::Widget; 4] = [
                running_list.upcast_ref(),
                search.search_btn.upcast_ref(),
                create_btn.upcast_ref(),
                new_btn.upcast_ref(),
            ];
            focus_listbox(&others_list, None, 0, &fallbacks);
        });
    }

    fn register_focus_search_action(&self, ctx: &Rc<Ctx>) {
        let ctx_action = ctx.clone();
        let search = self.clone();
        let focus_search = gtk::gio::ActionEntry::builder("focus-search")
            .activate(move |_, _, _| {
                let nav_page = ctx_action.blocks_nav.visible_page();
                let nav_tag = nav_page.as_ref().and_then(|p| p.tag());
                if !can_activate_focus_search(
                    ctx_action.store.online(),
                    &ctx_action.current_page(),
                    nav_tag.as_deref(),
                    search.search_btn.get_visible(),
                ) {
                    return;
                }
                search.search_bar.set_search_mode(true);
                search.search_entry.grab_focus();
                search.search_entry.select_region(0, -1);
            })
            .build();
        ctx.window.add_action_entries([focus_search]);
    }
}
