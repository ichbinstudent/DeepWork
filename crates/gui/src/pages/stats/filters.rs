//! Block and date-range filter controls for the Statistics page.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{FREEZE_SESSION_BLOCK_ID, Stats, Status};
use deepwork_core::sync::JointSession;

use super::{DateRange, Filter, Whose};
use crate::a11y;
use crate::sync::Everyone;
use crate::util::{
    FormError, hbox, set_visible_with_fallback, start_label, text_button, vbox, wrap_label,
};
use crate::window::Ctx;

/// The ranges to choose from, in days. "Custom range" comes after them.
const DAYS: [i64; 5] = [7, 14, 30, 90, 365];

/// The ID of a block to choose, and what the user reads.
type Choice = (Option<String>, String);

/// The choices of blocks: all, each one there is, and deleted ones that appear
/// in `stats` or have a name in `names`, from the sessions.
pub(super) fn block_choices(
    status: &Status,
    stats: &Stats,
    names: &BTreeMap<String, String>,
) -> Vec<Choice> {
    let mut choices = vec![(None, "All blocks".into())];
    let blocks = status.blocks.iter();
    choices.extend(blocks.map(|b| (Some(b.id.clone()), b.config.name.clone())));
    let mut deleted: BTreeSet<&String> = stats.values().flat_map(|day| day.blocks.keys()).collect();
    deleted.extend(names.keys());
    deleted.retain(|id| status.blocks.iter().all(|b| b.id != **id));
    if deleted.remove(&FREEZE_SESSION_BLOCK_ID.to_string()) {
        choices.push((Some(FREEZE_SESSION_BLOCK_ID.into()), "Freeze".into()));
    }
    choices.extend(deleted.into_iter().map(|id| {
        let label = match names.get(id) {
            Some(name) => format!("{name} (deleted)"),
            None => format!("Deleted block ({id})"),
        };
        (Some(id.clone()), label)
    }));
    choices
}

/// The choices of computers. None if there's only this one.
fn computer_choices(everyone: &Everyone) -> Vec<(Whose, String)> {
    if everyone.others.is_empty() {
        return vec![];
    }
    let mut choices = vec![
        (Whose::All, "All computers".into()),
        (Whose::This, "This computer".into()),
    ];
    let others = everyone.others.iter().map(|other| &other.computer);
    choices.extend(others.map(|c| (Whose::Other(c.id.clone()), c.name.clone())));
    choices
}

pub(super) struct FilterBar {
    pub widget: gtk::Box,
    computers: gtk::DropDown,
    blocks: gtk::DropDown,
    range: gtk::DropDown,
    start: gtk::Entry,
    end: gtk::Entry,
    error: FormError,
    choices: RefCell<Vec<Choice>>,
    /// The custom range, once applied.
    custom: RefCell<DateRange>,
    /// The names of blocks in sessions.
    names: RefCell<BTreeMap<String, String>>,
    whose: RefCell<Vec<(Whose, String)>>,
    on_change: RefCell<Option<Rc<dyn Fn()>>>,
    updating: Cell<bool>,
}

impl FilterBar {
    pub(super) fn new(ctx: &Rc<Ctx>, now: f64) -> Rc<Self> {
        let computers = a11y::drop_down(&["All computers"], "Computers");
        computers.set_visible(false);
        let blocks = a11y::drop_down(&["All blocks"], "Filter by block");
        blocks.set_hexpand(true);
        let mut ranges = DAYS.map(|days| format!("Last {days} days")).to_vec();
        ranges.push("Custom range".into());
        let ranges: Vec<_> = ranges.iter().map(String::as_str).collect();
        let range = a11y::drop_down(&ranges, "Date range");
        range.set_selected(1);
        let row = hbox(12).build();
        append!(row; computers, blocks, range);
        ctx.when_narrow(&row, "orientation", gtk::Orientation::Vertical);

        let recent = DateRange::last(14, now).dates;
        let hint = wrap_label("Format: YYYY-MM-DD")
            .css_classes(["caption", "muted-text"])
            .build();
        let fields = crate::util::wrap_box(8, 8).build();
        let field = |title: &str, date: &String| {
            let label = start_label(title)
                .css_classes(["caption", "muted-text"])
                .build();
            let entry = gtk::Entry::builder()
                .text(date)
                .placeholder_text("YYYY-MM-DD")
                .width_chars(12)
                .build();
            label.set_mnemonic_widget(Some(&entry));
            a11y::set_labelled_by(&entry, &[label.upcast_ref()]);
            a11y::set_described_by(&entry, &[hint.upcast_ref()]);
            let field = vbox(4).build();
            append!(field; label, entry);
            fields.append(&field);
            entry
        };
        let (start, end) = (
            field("Start date", &recent[0]),
            field("End date", &recent[13]),
        );
        let apply = text_button("Apply", &["suggested-action"]);
        apply.set_valign(gtk::Align::End);
        fields.append(&apply);
        let custom_row = vbox(6).visible(false).build();
        append!(custom_row; fields, hint);

        let error = FormError::unbound();
        let widget = vbox(8).build();
        append!(widget; row, custom_row, error.widget());

        let custom = DateRange::custom(&recent[0], &recent[13]).expect("two weeks are a range");
        let bar = Rc::new(Self {
            widget,
            computers,
            blocks,
            range,
            start,
            end,
            error,
            choices: RefCell::default(),
            custom: RefCell::new(custom),
            names: RefCell::default(),
            whose: RefCell::default(),
            on_change: RefCell::default(),
            updating: Cell::new(false),
        });
        for choice in [&bar.computers, &bar.blocks] {
            choice.connect_selected_notify(with!([bar], move |_| bar.changed()));
        }
        bar.range
            .connect_selected_notify(with!([bar], move |range| {
                let custom = range.selected() as usize == DAYS.len();
                set_visible_with_fallback(&custom_row, custom, &widgets![range]);
                bar.error.clear();
                bar.changed();
            }));
        apply.connect_clicked(with!([bar], move |_| bar.apply()));
        for entry in [&bar.start, &bar.end] {
            bar.error.clear_on_changed(entry);
            entry.connect_activate(with!([bar], move |_| bar.apply()));
        }
        bar
    }

    pub(super) fn connect_changed(&self, on_change: Rc<dyn Fn()>) {
        self.on_change.replace(Some(on_change));
    }

    fn changed(&self) {
        let on_change = self.on_change.borrow().clone();
        if let Some(on_change) = on_change.filter(|_| !self.updating.get()) {
            on_change();
        }
    }

    fn apply(&self) {
        match DateRange::custom(&self.start.text(), &self.end.text()) {
            Ok(range) => {
                self.error.clear();
                self.custom.replace(range);
                self.changed();
            }
            Err(msg) => {
                let wrong = if msg.starts_with("End date") {
                    &self.end
                } else {
                    &self.start
                };
                self.error.set_for(wrong, msg);
            }
        }
    }

    fn block_id(&self) -> Option<String> {
        let choices = self.choices.borrow();
        choices.get(self.blocks.selected() as usize)?.0.clone()
    }

    pub(super) fn selected(&self, now: f64) -> (Filter, DateRange) {
        let range = match DAYS.get(self.range.selected() as usize) {
            Some(days) => DateRange::last(*days, now),
            None => self.custom.borrow().clone(),
        };
        let filter = Filter {
            whose: self.whose(),
            block_id: self.block_id(),
            start_date: range.dates.first().cloned(),
            end_date: range.dates.last().cloned(),
            query: None,
        };
        (filter, range)
    }

    pub(super) fn whose(&self) -> Whose {
        let choices = self.whose.borrow();
        let selected = choices.get(self.computers.selected() as usize);
        selected.map(|(whose, _)| whose.clone()).unwrap_or_default()
    }

    /// Offer the computers there are now: all of them, unless the user picked one.
    pub(super) fn set_computers(&self, everyone: &Everyone) {
        let choices = computer_choices(everyone);
        if *self.whose.borrow() == choices {
            return;
        }
        let selected = self.whose();
        let had_any = !self.whose.borrow().is_empty();
        let index = choices.iter().position(|(whose, _)| *whose == selected);
        let index = index.filter(|_| had_any).unwrap_or(0);
        let is_there = !choices.is_empty();
        self.offer(&self.computers, &choices, index);
        self.whose.replace(choices);
        set_visible_with_fallback(&self.computers, is_there, &widgets![self.blocks]);
    }

    /// Replaces the choices without telling anyone.
    fn offer<T>(&self, list: &gtk::DropDown, choices: &[(T, String)], selected: usize) {
        let labels: Vec<_> = choices.iter().map(|(_, label)| label.as_str()).collect();
        self.updating.set(true);
        list.set_model(Some(&gtk::StringList::new(&labels)));
        list.set_selected(selected as u32);
        self.updating.set(false);
    }

    /// Offer the blocks there are now.
    pub(super) fn set_blocks(&self, status: &Status, stats: &Stats) {
        let choices = block_choices(status, stats, &self.names.borrow());
        if *self.choices.borrow() == choices {
            return;
        }
        let selected = self.block_id();
        let index = choices.iter().position(|(id, _)| *id == selected);
        self.offer(&self.blocks, &choices, index.unwrap_or(0));
        self.choices.replace(choices);
    }

    /// Learn what deleted blocks were called.
    pub(super) fn learn_names(&self, sessions: &[JointSession]) {
        let mut names = self.names.borrow_mut();
        let known = names.len();
        let sessions = sessions.iter().map(|joint| &joint.session);
        for s in sessions.filter(|s| !s.block_name.trim().is_empty()) {
            names
                .entry(s.block_id.clone())
                .or_insert_with(|| s.block_name.clone());
        }
        let learned = names.len() > known;
        drop(names);
        if learned {
            self.changed();
        }
    }
}
