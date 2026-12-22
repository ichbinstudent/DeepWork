//! "Notifications" warning-minutes preference section.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{format_warning_minutes, parse_warning_minutes};
use deepwork_core::protocol::Status;

use crate::util::{FormError, has_focus_within};
use crate::window::Ctx;

use super::save::save_settings;

pub(super) struct NotificationsSection {
    group: adw::PreferencesGroup,
    warning_row: adw::EntryRow,
    in_flight: Rc<Cell<bool>>,
    last_synced_warnings: Rc<RefCell<Option<Vec<u32>>>>,
}

impl NotificationsSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Notifications")
            .description(
                "Desktop warnings before a scheduled block starts or a break ends. \
                 Enter comma-separated minutes (for example, 5, 1), or leave empty to turn off.",
            )
            .build();
        let warning_row = adw::EntryRow::builder()
            .title("Warn before blocking (minutes)")
            .show_apply_button(true)
            .build();
        let warning_error = FormError::new(&warning_row);
        warning_error.clear_on_changed(&warning_row);
        group.add(&warning_row);
        group.add(warning_error.widget());

        let last_synced_warnings: Rc<RefCell<Option<Vec<u32>>>> = Rc::new(RefCell::new(None));
        let in_flight = Rc::new(Cell::new(false));
        {
            let (ctx, warning_error, in_flight, last_synced_warnings) = (
                ctx.clone(),
                warning_error.clone(),
                in_flight.clone(),
                last_synced_warnings.clone(),
            );
            warning_row.connect_apply(move |row| {
                if in_flight.get() {
                    return;
                }
                warning_error.clear();
                let parsed = match parse_warning_minutes(&row.text()) {
                    Ok(v) => v,
                    Err(e) => {
                        warning_error.set(&e.0);
                        return;
                    }
                };
                let row_pre = row.clone();
                let (row_post, last_synced_post) = (row.clone(), last_synced_warnings.clone());
                save_settings(
                    &ctx,
                    &in_flight,
                    row,
                    &warning_error,
                    move || row_pre.set_sensitive(false),
                    move |settings| settings.warning_minutes = parsed,
                    move |_ctx, status| {
                        row_post.set_sensitive(true);
                        if let Some(s) = status {
                            let formatted = format_warning_minutes(&s.settings.warning_minutes);
                            if row_post.text().as_str() != formatted {
                                row_post.set_text(&formatted);
                            }
                            *last_synced_post.borrow_mut() =
                                Some(s.settings.warning_minutes.clone());
                        }
                    },
                );
            });
        }

        Self {
            group,
            warning_row,
            in_flight,
            last_synced_warnings,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn focus_fallback(&self) -> gtk::Widget {
        self.warning_row.clone().upcast()
    }

    pub(super) fn update(&self, status: &Status) {
        if self.in_flight.get() {
            return;
        }
        let changed = self.last_synced_warnings.borrow().as_deref()
            != Some(status.settings.warning_minutes.as_slice());
        if changed
            && (self.last_synced_warnings.borrow().is_none()
                || !has_focus_within(&self.warning_row))
        {
            let formatted = format_warning_minutes(&status.settings.warning_minutes);
            if self.warning_row.text().as_str() != formatted {
                self.warning_row.set_text(&formatted);
            }
            *self.last_synced_warnings.borrow_mut() = Some(status.settings.warning_minutes.clone());
        }
        self.warning_row.set_sensitive(true);
    }
}
