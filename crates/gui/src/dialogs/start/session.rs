//! Multi-block focus session start dialog.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use crate::a11y;
use crate::announce::announce_widget;
use crate::dialogs::timers::DebounceTimer;
use crate::dialogs::{DEBOUNCE, big_button, vbox};
use crate::pages::dashboard::block_matches_search;
use crate::util::{
    AsyncFocusGuard, MODE_CHOICES, decorative_icon, decorative_lock_icon, dot, glib_escape,
    idle_block_summary, plural, present_dialog_with_focus, row_key, set_row_key,
    set_sensitive_with_fallback, text_button,
};
use crate::window::Ctx;

use super::confirm::{confirm_strict_start_blocks, update_session_lock_row};
use super::timer_controls::{PreviewOptions, TimerControls};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChecklistSelectionSummary {
    pub(super) selected_count: usize,
    pub(super) total_blocks: usize,
    pub(super) hidden_selected_count: usize,
    pub(super) has_unchecked_visible: bool,
}

impl ChecklistSelectionSummary {
    pub(super) fn label(self) -> String {
        if self.hidden_selected_count > 0 {
            format!(
                "{} of {} selected ({} hidden)",
                self.selected_count, self.total_blocks, self.hidden_selected_count
            )
        } else {
            format!("{} of {} selected", self.selected_count, self.total_blocks)
        }
    }

    pub(super) fn can_select_all(self) -> bool {
        self.has_unchecked_visible
    }

    pub(super) fn can_clear(self) -> bool {
        self.selected_count > 0
    }
}

pub(super) fn summarize_checklist_selection(
    blocks: &[BlockStatus],
    selected_ids: &BTreeSet<String>,
    query: &str,
) -> ChecklistSelectionSummary {
    let mut selected_count = 0;
    let mut hidden_selected_count = 0;
    let mut has_unchecked_visible = false;
    for b in blocks {
        let visible = block_matches_search(&b.config, query);
        let selected = selected_ids.contains(&b.id);
        if selected {
            selected_count += 1;
            if !visible {
                hidden_selected_count += 1;
            }
        } else if visible {
            has_unchecked_visible = true;
        }
    }
    ChecklistSelectionSummary {
        selected_count,
        total_blocks: blocks.len(),
        hidden_selected_count,
        has_unchecked_visible,
    }
}

pub(super) struct SessionChecklist {
    blocks: Rc<Vec<BlockStatus>>,
    pub(super) filter_entry: gtk::SearchEntry,
    filter_query: Rc<RefCell<String>>,
    selection_bar: gtk::Box,
    pub(super) selection_label: gtk::Label,
    pub(super) select_all_btn: gtk::Button,
    pub(super) clear_sel_btn: gtk::Button,
    pub(super) checklist: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>>,
    selected_ids: Rc<RefCell<BTreeSet<String>>>,
    bulk_updating: Rc<Cell<bool>>,
    last_announced_summary: RefCell<String>,
}

impl SessionChecklist {
    pub(super) fn new(blocks: &Rc<Vec<BlockStatus>>, init_now: f64) -> Self {
        let selected_ids: Rc<RefCell<BTreeSet<String>>> = Rc::default();
        let filter_query: Rc<RefCell<String>> = Rc::default();
        let checks: Rc<RefCell<Vec<(String, gtk::CheckButton)>>> = Rc::default();

        let filter_entry = gtk::SearchEntry::builder()
            .placeholder_text("Filter blocks…")
            .hexpand(true)
            .search_delay(0)
            .build();
        a11y::set_label(&filter_entry, "Filter blocks");

        let selection_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        let initial_label = format!("0 of {} selected", blocks.len());
        let selection_label = gtk::Label::builder()
            .label(&initial_label)
            .xalign(0.0)
            .hexpand(true)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["muted-text", "caption"])
            .build();
        let select_all_btn = text_button("Select all", &["flat"]);
        let clear_sel_btn = text_button("Clear", &["flat"]);
        selection_bar.append(&selection_label);
        selection_bar.append(&select_all_btn);
        selection_bar.append(&clear_sel_btn);

        let checklist = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .build();
        checklist.add_css_class("boxed-list");
        let empty_placeholder = gtk::Label::builder()
            .label("No matching blocks")
            .margin_top(16)
            .margin_bottom(16)
            .css_classes(["muted-text"])
            .build();
        checklist.set_placeholder(Some(&empty_placeholder));

        for b in blocks.iter() {
            let row = adw::ActionRow::builder()
                .title(glib_escape(&b.config.name))
                .subtitle(glib_escape(&idle_block_summary(b, init_now)))
                .activatable(true)
                .build();
            set_row_key(&row, &b.id);
            row.add_prefix(&dot(&b.config.color));
            if b.config.lock != LockKind::None {
                row.add_suffix(&decorative_lock_icon(b.config.lock));
            }
            let check = gtk::CheckButton::builder()
                .valign(gtk::Align::Center)
                .build();
            a11y::set_label(&check, &format!("Select {}", b.config.name));
            row.add_suffix(&check);
            row.set_activatable_widget(Some(&check));
            checks.borrow_mut().push((b.id.clone(), check));
            checklist.append(&row);
        }

        {
            let blocks_filter = blocks.clone();
            let query_filter = filter_query.clone();
            checklist.set_filter_func(move |row| {
                let Some(id) = row_key(row) else {
                    return true;
                };
                let q = query_filter.borrow();
                blocks_filter
                    .iter()
                    .find(|b| b.id == id)
                    .is_none_or(|b| block_matches_search(&b.config, &q))
            });
        }

        let visible_rows = blocks.len().clamp(2, 4) as i32;
        let scroller = gtk::ScrolledWindow::builder()
            .child(&checklist)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(visible_rows * 56)
            .max_content_height(240)
            .build();

        Self {
            blocks: blocks.clone(),
            filter_entry,
            filter_query,
            selection_bar,
            selection_label,
            select_all_btn,
            clear_sel_btn,
            checklist,
            scroller,
            checks,
            selected_ids,
            bulk_updating: Rc::new(Cell::new(false)),
            last_announced_summary: RefCell::new(initial_label),
        }
    }

    pub(super) fn append_to(&self, content: &gtk::Box) {
        content.append(&self.filter_entry);
        content.append(&self.selection_bar);
        content.append(&self.scroller);
    }

    pub(super) fn connect_selection(&self, on_changed: Rc<dyn Fn()>) {
        for (id, check) in self.checks.borrow().iter() {
            let (id, selected_ids, bulk_updating, on_changed) = (
                id.clone(),
                self.selected_ids.clone(),
                self.bulk_updating.clone(),
                on_changed.clone(),
            );
            check.connect_toggled(move |c| {
                if c.is_active() {
                    selected_ids.borrow_mut().insert(id.clone());
                } else {
                    selected_ids.borrow_mut().remove(&id);
                }
                if !bulk_updating.get() {
                    on_changed();
                }
            });
        }
        {
            let (checklist_ref, filter_query, on_changed) = (
                self.checklist.clone(),
                self.filter_query.clone(),
                on_changed.clone(),
            );
            self.filter_entry.connect_changed(move |entry| {
                *filter_query.borrow_mut() = entry.text().to_string();
                checklist_ref.invalidate_filter();
                on_changed();
            });
        }
        {
            let (blocks, filter_query, checks, bulk_updating, on_changed) = (
                self.blocks.clone(),
                self.filter_query.clone(),
                self.checks.clone(),
                self.bulk_updating.clone(),
                on_changed.clone(),
            );
            self.select_all_btn.connect_clicked(move |_| {
                let query = filter_query.borrow().clone();
                bulk_updating.set(true);
                for (id, check) in checks.borrow().iter() {
                    let visible = blocks
                        .iter()
                        .find(|b| b.id == *id)
                        .is_none_or(|b| block_matches_search(&b.config, &query));
                    if visible && !check.is_active() {
                        check.set_active(true);
                    }
                }
                bulk_updating.set(false);
                on_changed();
            });
        }
        {
            let (checks, bulk_updating) = (self.checks.clone(), self.bulk_updating.clone());
            self.clear_sel_btn.connect_clicked(move |_| {
                bulk_updating.set(true);
                for (_, check) in checks.borrow().iter() {
                    if check.is_active() {
                        check.set_active(false);
                    }
                }
                bulk_updating.set(false);
                on_changed();
            });
        }
    }

    fn selected_blocks<'a>(&self, blocks: &'a [BlockStatus]) -> Vec<&'a BlockStatus> {
        let chosen = self.selected_ids.borrow();
        blocks.iter().filter(|b| chosen.contains(&b.id)).collect()
    }

    pub(super) fn update_controls(&self, announce_selection: bool) {
        let selected = self.selected_ids.borrow();
        let query = self.filter_query.borrow();
        let summary = summarize_checklist_selection(&self.blocks, &selected, &query);
        let label = summary.label();
        self.selection_label.set_label(&label);

        let can_select_all = summary.can_select_all();
        let can_clear = summary.can_clear();
        // Enable any button becoming sensitive first so the opposite button can
        // fall back to it when disabled.
        if can_select_all {
            self.select_all_btn.set_sensitive(true);
        }
        if can_clear {
            self.clear_sel_btn.set_sensitive(true);
        }
        if !can_select_all {
            set_sensitive_with_fallback(
                &self.select_all_btn,
                false,
                &[
                    self.clear_sel_btn.upcast_ref(),
                    self.filter_entry.upcast_ref(),
                    self.checklist.upcast_ref(),
                ],
            );
        }
        if !can_clear {
            set_sensitive_with_fallback(
                &self.clear_sel_btn,
                false,
                &[
                    self.select_all_btn.upcast_ref(),
                    self.filter_entry.upcast_ref(),
                    self.checklist.upcast_ref(),
                ],
            );
        }

        let mut last = self.last_announced_summary.borrow_mut();
        if *last != label {
            *last = label.clone();
            drop(last);
            if announce_selection {
                announce_widget(
                    &self.selection_label,
                    &label,
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
        }
    }

    fn first_row(&self) -> Option<gtk::ListBoxRow> {
        self.checklist.row_at_index(0)
    }
}

struct SessionDialog {
    ctx: Rc<Ctx>,
    dialog: adw::Dialog,
    blocks: Rc<Vec<BlockStatus>>,
    checklist: SessionChecklist,
    timer: TimerControls,
    lock_row: adw::ActionRow,
    lock_icon: gtk::Image,
    go: gtk::Button,
    debounce: DebounceTimer,
    in_flight: Cell<bool>,
}

impl SessionDialog {
    fn refresh(&self, announce_timer: bool, announce_selection: bool) {
        let now = deepwork_core::now();
        let selected_blocks = self.checklist.selected_blocks(&self.blocks);
        let count = selected_blocks.len();
        self.checklist.update_controls(announce_selection);
        update_session_lock_row(&self.lock_row, &self.lock_icon, &selected_blocks);
        let btn_label = if count == 0 {
            "Start session".to_string()
        } else {
            format!("Start {}", plural(count, "block", "blocks"))
        };
        self.go.set_label(&btn_label);

        let valid = self.timer.update_preview(
            &self.ctx,
            &self.debounce,
            PreviewOptions {
                now,
                min_after: None,
                window_end: None,
                announce: announce_timer,
            },
            |m| now + m as f64 * 60.0,
        );
        self.go
            .set_sensitive(!self.in_flight.get() && count > 0 && valid);
    }

    fn finish_failed(&self, focus_guard: &AsyncFocusGuard) {
        self.in_flight.set(false);
        self.refresh(false, false);
        focus_guard.restore();
    }

    fn submit_session_start(self: &Rc<Self>, btn: &gtk::Button) {
        if self.in_flight.get() {
            return;
        }
        let focus_guard = AsyncFocusGuard::capture(btn);
        let current_blocks: Vec<BlockStatus> = self
            .checklist
            .selected_blocks(&self.blocks)
            .into_iter()
            .map(|b| self.ctx.store.block(&b.id).unwrap_or_else(|| b.clone()))
            .collect();
        if current_blocks.is_empty() {
            return;
        }
        let now = deepwork_core::now();
        let (minutes, pref_minutes) =
            match self.timer.resolve_minutes(now, |chosen| chosen, None, true) {
                Ok(pair) => pair,
                Err(msg) => {
                    if let Some(msg) = msg {
                        self.timer.until().set_error(&msg);
                        self.refresh(false, false);
                        focus_guard.restore();
                    }
                    return;
                }
            };
        self.in_flight.set(true);
        btn.set_sensitive(false);
        self.confirm_and_start_blocks(current_blocks, minutes, pref_minutes, focus_guard);
    }

    fn confirm_and_start_blocks(
        self: &Rc<Self>,
        current_blocks: Vec<BlockStatus>,
        minutes: u32,
        pref_minutes: Option<u32>,
        focus_guard: AsyncFocusGuard,
    ) {
        let ids: Vec<String> = current_blocks.iter().map(|b| b.id.clone()).collect();
        let names: Vec<String> = current_blocks
            .iter()
            .map(|b| b.config.name.clone())
            .collect();
        let run_start = {
            let ctrl = self.clone();
            let focus_guard = focus_guard.clone();
            move || {
                let ids_rpc = ids.clone();
                let ids_done = ids.clone();
                let names_done = names.clone();
                let ctrl_done = ctrl.clone();
                let focus_done = focus_guard.clone();
                ctrl.ctx.act(
                    move |c| c.start_blocks(&ids_rpc, minutes),
                    move |res| {
                        if res.is_some() {
                            ctrl_done.in_flight.set(false);
                            if let Some(chosen) = pref_minutes
                                && let Some(first_id) = ids_done.first()
                            {
                                crate::prefs::save_last_start(first_id, chosen);
                            }
                            ctrl_done.dialog.close();
                            ctrl_done.toast_started(&ids_done, &names_done, minutes);
                        } else {
                            ctrl_done.finish_failed(&focus_done);
                        }
                    },
                );
            }
        };

        let refs: Vec<&BlockStatus> = current_blocks.iter().collect();
        if refs.iter().any(|b| b.config.lock.is_strict()) {
            let ctrl = self.clone();
            confirm_strict_start_blocks(&self.ctx, &refs, minutes, false, run_start, move || {
                ctrl.finish_failed(&focus_guard);
            });
        } else {
            run_start();
        }
    }

    fn toast_started(&self, ids: &[String], names: &[String], minutes: u32) {
        let fallback_end = deepwork_core::now() + minutes as f64 * 60.0;
        let end = ids
            .iter()
            .filter_map(|id| self.ctx.store.block(id)?.window_end)
            .fold(0.0_f64, f64::max);
        let until = format_time(if end > 0.0 { end } else { fallback_end });
        if names.len() == 1 {
            self.ctx
                .toast(&format!("“{}” is on until {until}", names[0]));
        } else {
            self.ctx.toast(&format!(
                "Started {} until {until}",
                plural(names.len(), "block", "blocks")
            ));
        }
    }
}

fn build_session_shell(content: &gtk::Box, go: &gtk::Button) -> adw::Dialog {
    let footer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(6)
        .margin_bottom(14)
        .margin_start(24)
        .margin_end(24)
        .build();
    footer.append(go);

    let scroller = gtk::ScrolledWindow::builder()
        .child(content)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&scroller));
    tv.add_bottom_bar(&footer);
    adw::Dialog::builder()
        .title("Start session")
        .content_width(480)
        .content_height(700)
        .child(&tv)
        .build()
}

/// Start a focus session with one or more idle blocks sharing the same timer.
pub fn start_session(ctx: &Rc<Ctx>, blocks: &[BlockStatus]) {
    if blocks.is_empty() {
        return;
    }
    let init_now = deepwork_core::now();
    let blocks_rc = Rc::new(blocks.to_vec());
    let content = vbox(16);

    let heading = a11y::heading_label("Choose blocks to start", 2, "title-4");
    heading.set_wrap(true);
    content.append(&heading);

    let checklist = SessionChecklist::new(&blocks_rc, init_now);
    checklist.append_to(&content);

    let initial = crate::prefs::last_duration_minutes();
    let timer = TimerControls::new(MODE_CHOICES, initial, init_now, None);
    timer.append_to(&content, None);

    let lock_icon = decorative_icon("changes-allow-symbolic");
    let lock_row = adw::ActionRow::builder()
        .title("No blocks selected")
        .subtitle("Check one or more blocks above to start them together.")
        .build();
    lock_row.add_prefix(&lock_icon);
    let lock_group = adw::PreferencesGroup::new();
    lock_group.add(&lock_row);
    content.append(&lock_group);

    let go = big_button("Start session", "suggested-action");
    let dialog = build_session_shell(&content, &go);
    let debounce = DebounceTimer::new(&dialog, DEBOUNCE);

    let ctrl = Rc::new(SessionDialog {
        ctx: ctx.clone(),
        dialog: dialog.clone(),
        blocks: blocks_rc,
        checklist,
        timer,
        lock_row,
        lock_icon,
        go,
        debounce,
        in_flight: Cell::new(false),
    });

    let on_refresh: Rc<dyn Fn(bool)> = {
        let ctrl = ctrl.clone();
        Rc::new(move |announce| ctrl.refresh(announce, false))
    };
    {
        let c = ctrl.clone();
        ctrl.checklist
            .connect_selection(Rc::new(move || c.refresh(false, true)));
    }
    ctrl.timer.connect_signals(Rc::new(|_| None), on_refresh);
    ctrl.timer.set_total(initial, false);
    ctrl.refresh(false, false);

    {
        let c = ctrl.clone();
        ctrl.go
            .connect_clicked(move |btn| c.submit_session_start(btn));
    }

    ctrl.timer.bind_activate(&ctrl.go);
    dialog.set_default_widget(Some(&ctrl.go));
    let first_row = ctrl.checklist.first_row();
    present_dialog_with_focus(&dialog, &ctx.window, first_row.as_ref());
}
