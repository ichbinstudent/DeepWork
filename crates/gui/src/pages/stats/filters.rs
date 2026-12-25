//! Block and date-range filter controls for the Statistics page.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{SessionRecord, Stats, Status};

use crate::a11y;
use crate::util::{FormError, set_visible_with_fallback};
use crate::window::Ctx;

use super::export::ExportFilterContext;
use super::{
    BlockOption, DateRangePreset, ResolvedDateRange, build_block_options, day_key,
    resolve_date_range,
};

pub(crate) fn is_end_date_error(msg: &str) -> bool {
    msg.starts_with("End date")
}

#[derive(Clone)]
pub(super) struct FilterBarSection {
    container: gtk::Box,
    block_model: gtk::StringList,
    block_dropdown: gtk::DropDown,
    range_dropdown: gtk::DropDown,
    custom_row: gtk::Box,
    start_entry: gtk::Entry,
    end_entry: gtk::Entry,
    apply_custom_btn: gtk::Button,
    range_error: FormError,
    block_options: Rc<RefCell<Vec<BlockOption>>>,
    selected_block_id: Rc<RefCell<Option<String>>>,
    selected_preset: Rc<Cell<DateRangePreset>>,
    applied_custom: Rc<RefCell<(String, String)>>,
    session_names: Rc<RefCell<BTreeMap<String, String>>>,
    syncing_blocks: Rc<Cell<bool>>,
}

impl FilterBarSection {
    pub(super) fn new(ctx: &Rc<Ctx>, now_init: f64) -> Self {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let filter_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();

        let block_model = gtk::StringList::new(&["All blocks"]);
        let block_dropdown = gtk::DropDown::builder()
            .model(&block_model)
            .selected(0)
            .hexpand(true)
            .build();
        a11y::set_label(&block_dropdown, "Filter by block");

        let range_model = gtk::StringList::new(&[
            "Last 7 days",
            "Last 14 days",
            "Last 30 days",
            "Last 90 days",
            "Last 365 days",
            "Custom range",
        ]);
        let range_dropdown = gtk::DropDown::builder()
            .model(&range_model)
            .selected(1) // Default: Last 14 days
            .build();
        a11y::set_label(&range_dropdown, "Date range");

        filter_row.append(&block_dropdown);
        filter_row.append(&range_dropdown);
        ctx.narrow.add_setter(
            &filter_row,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        ctx.compact.add_setter(
            &filter_row,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        container.append(&filter_row);

        let custom_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .visible(false)
            .build();
        let custom_fields = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(8)
            .build();

        let start_field = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        let start_label = gtk::Label::builder()
            .label("Start date")
            .xalign(0.0)
            .css_classes(["caption", "muted-text"])
            .build();
        let start_entry = gtk::Entry::builder()
            .text(day_key(13, now_init))
            .placeholder_text("YYYY-MM-DD")
            .width_chars(12)
            .build();
        start_label.set_mnemonic_widget(Some(&start_entry));
        a11y::set_labelled_by(&start_entry, &[start_label.upcast_ref()]);
        start_field.append(&start_label);
        start_field.append(&start_entry);

        let end_field = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        let end_label = gtk::Label::builder()
            .label("End date")
            .xalign(0.0)
            .css_classes(["caption", "muted-text"])
            .build();
        let end_entry = gtk::Entry::builder()
            .text(day_key(0, now_init))
            .placeholder_text("YYYY-MM-DD")
            .width_chars(12)
            .build();
        end_label.set_mnemonic_widget(Some(&end_entry));
        a11y::set_labelled_by(&end_entry, &[end_label.upcast_ref()]);
        end_field.append(&end_label);
        end_field.append(&end_entry);

        let apply_custom_btn = gtk::Button::builder()
            .label("Apply")
            .valign(gtk::Align::End)
            .css_classes(["suggested-action"])
            .build();
        custom_fields.append(&start_field);
        custom_fields.append(&end_field);
        custom_fields.append(&apply_custom_btn);

        let format_hint = gtk::Label::builder()
            .label("Format: YYYY-MM-DD")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["caption", "muted-text"])
            .build();
        a11y::set_described_by(&start_entry, &[format_hint.upcast_ref()]);
        a11y::set_described_by(&end_entry, &[format_hint.upcast_ref()]);

        custom_row.append(&custom_fields);
        custom_row.append(&format_hint);
        container.append(&custom_row);

        let range_error = FormError::unbound();
        range_error.clear_on_changed(&start_entry);
        range_error.clear_on_changed(&end_entry);
        container.append(range_error.widget());

        Self {
            container,
            block_model,
            block_dropdown,
            range_dropdown,
            custom_row,
            start_entry,
            end_entry,
            apply_custom_btn,
            range_error,
            block_options: Rc::new(RefCell::new(vec![BlockOption {
                id: None,
                label: "All blocks".into(),
            }])),
            selected_block_id: Rc::new(RefCell::new(None)),
            selected_preset: Rc::new(Cell::new(DateRangePreset::Days14)),
            applied_custom: Rc::new(RefCell::new((day_key(13, now_init), day_key(0, now_init)))),
            session_names: Rc::default(),
            syncing_blocks: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.container
    }

    pub(super) fn selected_block_id(&self) -> Option<String> {
        self.selected_block_id.borrow().clone()
    }

    /// Sync block dropdown options if active blocks or historical IDs changed.
    pub(super) fn sync_blocks(&self, status: Option<&Status>, stats: &Stats) {
        let new_opts = build_block_options(status, stats, &self.session_names.borrow());
        if *self.block_options.borrow() != new_opts {
            self.syncing_blocks.set(true);
            let cur_id = self.selected_block_id.borrow().clone();
            let labels: Vec<&str> = new_opts.iter().map(|o| o.label.as_str()).collect();
            let n = self.block_model.n_items();
            self.block_model.splice(0, n, &labels);
            let sel_idx = new_opts.iter().position(|o| o.id == cur_id).unwrap_or(0);
            if sel_idx == 0 && cur_id.is_some() {
                *self.selected_block_id.borrow_mut() = None;
            }
            self.block_dropdown.set_selected(sel_idx as u32);
            *self.block_options.borrow_mut() = new_opts;
            self.syncing_blocks.set(false);
        }
    }

    /// Resolve the active preset or custom date range, updating inline error state.
    pub(super) fn resolve_range(&self, now: f64) -> ResolvedDateRange {
        let preset = self.selected_preset.get();
        let (c_start, c_end) = self.applied_custom.borrow().clone();
        match resolve_date_range(preset, &c_start, &c_end, now) {
            Ok(r) => {
                if preset != DateRangePreset::Custom {
                    self.range_error.clear();
                }
                r
            }
            Err(msg) => {
                if !self.range_error.is_showing(msg) {
                    let target = if is_end_date_error(msg) {
                        &self.end_entry
                    } else {
                        &self.start_entry
                    };
                    self.range_error.set_for(target, msg);
                }
                resolve_date_range(DateRangePreset::Days14, "", "", now).unwrap()
            }
        }
    }

    /// Build the filter context snapshot passed to the export dialog.
    pub(super) fn export_context(&self, now: f64, query: Option<String>) -> ExportFilterContext {
        let (c_start, c_end) = self.applied_custom.borrow().clone();
        let resolved = resolve_date_range(self.selected_preset.get(), &c_start, &c_end, now)
            .unwrap_or_else(|_| resolve_date_range(DateRangePreset::Days14, "", "", now).unwrap());
        ExportFilterContext {
            block_id: self.selected_block_id.borrow().clone(),
            start_date: resolved.start_date,
            end_date: resolved.end_date,
            dates: resolved.dates,
            query,
        }
    }

    /// Learn deleted block names from loaded session history records.
    /// Returns `true` if any previously unseen block name was recorded.
    pub(super) fn record_session_names(&self, sessions: &[SessionRecord]) -> bool {
        let mut changed = false;
        let mut map = self.session_names.borrow_mut();
        for s in sessions {
            if !s.block_name.trim().is_empty() && !map.contains_key(&s.block_id) {
                map.insert(s.block_id.clone(), s.block_name.clone());
                changed = true;
            }
        }
        changed
    }

    /// Wire block dropdown, date-range dropdown, and custom date controls.
    pub(super) fn connect_changed(&self, on_change: Rc<dyn Fn()>) {
        self.block_dropdown.connect_selected_notify(with!(
            [
                block_options = self.block_options,
                selected_block_id = self.selected_block_id,
                syncing_blocks = self.syncing_blocks,
                on_change
            ],
            move |dd| {
                if syncing_blocks.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                let next_id = block_options.borrow().get(idx).and_then(|o| o.id.clone());
                *selected_block_id.borrow_mut() = next_id;
                on_change();
            }
        ));
        self.range_dropdown.connect_selected_notify(with!(
            [
                selected_preset = self.selected_preset,
                custom_row = self.custom_row,
                range_error = self.range_error,
                on_change
            ],
            move |dd| {
                let preset = DateRangePreset::from_index(dd.selected());
                selected_preset.set(preset);
                set_visible_with_fallback(
                    &custom_row,
                    preset == DateRangePreset::Custom,
                    &[dd.upcast_ref()],
                );
                if preset != DateRangePreset::Custom {
                    range_error.clear();
                }
                on_change();
            }
        ));
        {
            let apply = Rc::new(with!(
                [
                    start_entry = self.start_entry,
                    end_entry = self.end_entry,
                    applied_custom = self.applied_custom,
                    range_error = self.range_error
                ],
                move || {
                    let s = start_entry.text().trim().to_string();
                    let e = end_entry.text().trim().to_string();
                    match resolve_date_range(DateRangePreset::Custom, &s, &e, deepwork_core::now())
                    {
                        Ok(_) => {
                            range_error.clear();
                            *applied_custom.borrow_mut() = (s, e);
                            on_change();
                        }
                        Err(msg) => {
                            let target = if is_end_date_error(msg) {
                                &end_entry
                            } else {
                                &start_entry
                            };
                            range_error.set_for(target, msg);
                        }
                    }
                }
            ));
            self.apply_custom_btn
                .connect_clicked(with!([apply], move |_| apply()));
            self.start_entry
                .connect_activate(with!([apply], move |_| apply()));
            self.end_entry.connect_activate(move |_| apply());
        }
    }
}
