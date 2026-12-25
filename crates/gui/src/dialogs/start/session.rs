//! Dialog to start several blocks with one timer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;
use gtk::Align;

use super::confirm::{confirm_start, describe_locks};
use super::timer::Timer;
use crate::announce::announce_widget;
use crate::dialogs::{big_button, dialog_box, dialog_shell_with_footer};
use crate::pages::dashboard::block_matches_search;
use crate::util::{
    MODE_CHOICES, MODE_DURATION, MODE_UNTIL, boxed_list, decorative_icon, decorative_lock_icon,
    dot, glib_escape, hbox, idle_block_summary, plural, present_dialog_with_focus, set_row_key,
    set_sensitive_with_fallback, spawn, start_label, text_button, wire_search_escape,
};
use crate::window::Ctx;
use crate::{a11y, prefs};

/// The blocks to choose from, with a search.
pub(super) struct Checklist {
    blocks: Rc<Vec<BlockStatus>>,
    /// One for each block.
    checks: Vec<gtk::CheckButton>,
    pub(super) search: gtk::SearchEntry,
    pub(super) summary: gtk::Label,
    pub(super) select_all: gtk::Button,
    pub(super) clear: gtk::Button,
    list: gtk::ListBox,
    /// Several blocks are being checked.
    quiet: Cell<bool>,
    said: RefCell<String>,
}

impl Checklist {
    /// Adds itself to `content`.
    pub(super) fn new(blocks: &[BlockStatus], content: &gtk::Box) -> Rc<Self> {
        let blocks = Rc::new(blocks.to_vec());
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Filter blocks…")
            .hexpand(true)
            .search_delay(0)
            .build();
        a11y::set_label(&search, "Filter blocks");
        let summary = start_label("")
            .hexpand(true)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["muted-text", "caption"])
            .build();
        let [select_all, clear] =
            ["Select all", "Clear"].map(|label| text_button(label, &["flat"]));
        let bar = hbox(8).build();
        append!(bar; summary, select_all, clear);

        let list = boxed_list("Blocks");
        list.set_valign(Align::Start);
        list.set_overflow(gtk::Overflow::Hidden);
        let none = gtk::Label::builder()
            .label("No matching blocks")
            .margin_top(16)
            .margin_bottom(16)
            .css_classes(["muted-text"])
            .build();
        list.set_placeholder(Some(&none));
        let now = deepwork_core::now();
        let checks = blocks.iter().map(|b| {
            let name = &b.config.name;
            let check = gtk::CheckButton::builder().valign(Align::Center).build();
            let row = adw::ActionRow::builder()
                .title(glib_escape(name))
                .subtitle(glib_escape(&idle_block_summary(b, now)))
                .activatable_widget(&check)
                .build();
            a11y::set_label(&check, &format!("Select {name}"));
            set_row_key(&row, &b.id);
            row.add_prefix(&dot(&b.config.color));
            if b.config.lock != LockKind::None {
                row.add_suffix(&decorative_lock_icon(b.config.lock));
            }
            row.add_suffix(&check);
            list.append(&row);
            check
        });
        let checks = checks.collect();
        list.set_filter_func(with!([blocks, search], move |row| {
            let block = blocks.get(row.index() as usize);
            block.is_none_or(|b| block_matches_search(&b.config, &search.text()))
        }));
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(blocks.len().clamp(2, 4) as i32 * 56)
            .max_content_height(240)
            .build();
        append!(content; search, bar, scroller);
        Rc::new(Self {
            blocks,
            checks,
            search,
            summary,
            select_all,
            clear,
            list,
            quiet: Cell::default(),
            said: RefCell::default(),
        })
    }

    pub(super) fn connect(self: &Rc<Self>, changed: impl Fn() + 'static) {
        let changed = Rc::new(changed);
        for check in &self.checks {
            check.connect_toggled(with!(
                [changed],
                weak!([this = self], |_| if !this.quiet.get() {
                    changed();
                })
            ));
        }
        self.search.connect_changed(with!(
            [changed],
            weak!([this = self], |_| {
                this.list.invalidate_filter();
                changed();
            })
        ));
        for (button, active) in [(&self.select_all, true), (&self.clear, false)] {
            button.connect_clicked(with!(
                [changed],
                weak!([this = self], |_| {
                    this.quiet.set(true);
                    let query = this.search.text();
                    for (block, check) in this.blocks.iter().zip(&this.checks) {
                        if !active || block_matches_search(&block.config, &query) {
                            check.set_active(active);
                        }
                    }
                    this.quiet.set(false);
                    changed();
                })
            ));
        }
    }

    pub(super) fn chosen(&self) -> Vec<&BlockStatus> {
        let blocks = self.blocks.iter().zip(&self.checks);
        blocks
            .filter(|(_, check)| check.is_active())
            .map(|(block, _)| block)
            .collect()
    }

    /// Shows how many blocks are chosen, and what the buttons can do.
    pub(super) fn refresh(&self, announce: bool) {
        let query = self.search.text();
        let is_hidden = |b: &BlockStatus| !block_matches_search(&b.config, &query);
        let (chosen, all) = (self.chosen(), self.blocks.len());
        let mut text = format!("{} of {all} selected", chosen.len());
        let hidden = chosen.iter().filter(|b| is_hidden(b)).count();
        if hidden > 0 {
            text += &format!(" ({hidden} hidden)");
        }
        self.summary.set_label(&text);

        let shown = self.blocks.iter().filter(|b| !is_hidden(b)).count();
        let states = [
            (&self.select_all, shown > chosen.len() - hidden),
            (&self.clear, !chosen.is_empty()),
        ];
        // One that is turned off leaves the focus to the other.
        for (button, _) in states.iter().filter(|(_, on)| *on) {
            button.set_sensitive(true);
        }
        let all = widgets![self.select_all, self.clear, self.search, self.list];
        for (button, _) in states.iter().filter(|(_, on)| !on) {
            set_sensitive_with_fallback(*button, false, &all);
        }
        let is_new = self.said.replace(text.clone()) != text;
        if is_new && announce {
            let priority = gtk::AccessibleAnnouncementPriority::Medium;
            announce_widget(&self.summary, &text, priority);
        }
    }
}

struct SessionDialog {
    ctx: Rc<Ctx>,
    checklist: Rc<Checklist>,
    timer: Rc<Timer>,
    coach: Rc<crate::coach::OptionalCoachFields>,
    lock: adw::ActionRow,
    lock_icon: gtk::Image,
}

impl SessionDialog {
    fn refresh(&self, announce_timer: bool, announce_blocks: bool) {
        self.checklist.refresh(announce_blocks);
        let chosen = self.checklist.chosen();
        let (title, text, is_locked) = describe_locks(&chosen);
        self.lock.set_title(title);
        self.lock.set_subtitle(&glib_escape(&text));
        let icon = if is_locked {
            "changes-prevent-symbolic"
        } else {
            "changes-allow-symbolic"
        };
        self.lock_icon.set_icon_name(Some(icon));
        self.timer.go.set_label(&match chosen.len() {
            0 => "Start session".into(),
            n => format!("Start {}", plural(n, "block", "blocks")),
        });
        self.timer
            .refresh(&BlockStatus::default(), !chosen.is_empty(), announce_timer);
    }

    async fn submit(&self) -> Option<String> {
        let (ctx, timer) = (&self.ctx, &self.timer);
        let current = |b: &BlockStatus| ctx.store.block(&b.id).unwrap_or_else(|| b.clone());
        let blocks: Vec<_> = self.checklist.chosen().into_iter().map(current).collect();
        let first = blocks.first()?;
        let minutes = timer.minutes(&BlockStatus::default()).ok()?;
        let chosen = (timer.mode.get() == MODE_DURATION).then(|| timer.total.get());
        let planned_end = deepwork_core::now() + f64::from(minutes) * 60.0;
        if !confirm_start(ctx, &blocks, minutes, false).await {
            return None;
        }
        let ids: Vec<_> = blocks.iter().map(|b| b.id.clone()).collect();
        let coach_setup = self.coach.build_setup(minutes, ids.clone());
        ctx.act(with!([ids], move |c| {
            c.start_blocks_with_coach(&ids, minutes, coach_setup)
        }))
        .await?;
        if let Some(chosen) = chosen {
            prefs::save_last_start(&first.id, chosen);
        }
        let ends = ids.iter().filter_map(|id| ctx.store.block(id)?.window_end);
        let until = format_time(ends.reduce(f64::max).unwrap_or(planned_end));
        Some(match &blocks[..] {
            [block] => format!("“{}” is on until {until}", block.config.name),
            blocks => format!("Started {} blocks until {until}", blocks.len()),
        })
    }
}

/// Lets the user start one or more of these blocks, which aren't on.
pub fn start_session(ctx: &Rc<Ctx>, blocks: &[BlockStatus]) {
    if blocks.is_empty() {
        return;
    }
    let heading = a11y::heading_label("Choose blocks to start", 2, "title-4");
    heading.set_wrap(true);
    let content = dialog_box(16);
    content.append(&heading);
    let checklist = Checklist::new(blocks, &content);
    let go = big_button("Start session", "suggested-action");
    let (none, minutes) = (BlockStatus::default(), prefs::last_duration_minutes());
    let timer = Timer::new(ctx, MODE_CHOICES, minutes, &none, &go);
    timer.append_to(&content, None);
    let coach = Rc::new(crate::coach::OptionalCoachFields::new());
    content.append(&coach.group);
    let lock_icon = decorative_icon("changes-allow-symbolic");
    let lock = adw::ActionRow::new();
    lock.add_prefix(&lock_icon);
    let lock_group = adw::PreferencesGroup::new();
    lock_group.add(&lock);
    content.append(&lock_group);

    let dialog = dialog_shell_with_footer("Start session", 480, &content, &widgets![go]);
    dialog.set_default_widget(Some(&go));
    let escape = dialog.downgrade();
    wire_search_escape(&checklist.search, move || {
        if let Some(dialog) = escape.upgrade() {
            dialog.close();
        }
    });
    let this = Rc::new(SessionDialog {
        ctx: ctx.clone(),
        checklist,
        timer,
        coach,
        lock,
        lock_icon,
    });
    this.checklist
        .connect(weak!([this], || this.refresh(false, true)));
    this.timer
        .connect(|| {}, weak!([this], || this.refresh(true, false)));
    this.timer.modes.connect_changed(weak!([this], |mode| {
        this.timer.mode.set(mode);
        let now = Some(deepwork_core::now());
        this.timer
            .ask_for(mode == MODE_UNTIL, now, &BlockStatus::default());
        this.refresh(true, false);
    }));
    this.refresh(false, false);
    present_dialog_with_focus(
        &dialog,
        &ctx.window,
        this.checklist.list.row_at_index(0).as_ref(),
    );
    spawn(async move {
        let submit = async || this.submit().await;
        this.timer
            .run(&dialog, submit, || this.refresh(false, false))
            .await;
    });
}
