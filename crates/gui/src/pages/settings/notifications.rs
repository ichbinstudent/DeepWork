//! "Notifications" preference section: advance warning lead times and native OS
//! Do Not Disturb synchronization.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{format_warning_minutes, parse_warning_minutes};
use deepwork_core::protocol::Status;

use crate::platform::dnd_model::{DndStatus, UNSUPPORTED_DND_DETAIL};
use crate::prefs::{self, DndPrefs};
use crate::util::{FormError, decorative_image, has_focus_within};
use crate::window::Ctx;

use super::save::save_settings;

const DND_STATUS_ANNOUNCE_KEY: &str = "dnd_status";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DndStatusRowView {
    pub(super) title: &'static str,
    pub(super) subtitle: String,
    pub(super) icon_name: &'static str,
    pub(super) is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DndStatusView {
    pub(super) enable_sensitive: bool,
    pub(super) pause_breaks_sensitive: bool,
    pub(super) status_row: Option<DndStatusRowView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DndStatusAnnouncement {
    state_key: String,
    message: Option<String>,
    alert: bool,
    priority: gtk::AccessibleAnnouncementPriority,
}

fn dnd_status_announcement(status_row: Option<&DndStatusRowView>) -> DndStatusAnnouncement {
    match status_row {
        Some(row) if row.is_error => DndStatusAnnouncement {
            state_key: format!("error:{}:{}", row.title, row.subtitle),
            message: Some(format!("{}: {}", row.title, row.subtitle)),
            alert: true,
            priority: gtk::AccessibleAnnouncementPriority::High,
        },
        Some(row) => DndStatusAnnouncement {
            state_key: format!("info:{}:{}", row.title, row.subtitle),
            message: Some(format!("{}: {}", row.title, row.subtitle)),
            alert: false,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        },
        None => DndStatusAnnouncement {
            state_key: "ok".to_string(),
            message: None,
            alert: false,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        },
    }
}

pub(super) fn build_dnd_status_view(status: &DndStatus, prefs: &DndPrefs) -> DndStatusView {
    let status_row = if !status.available {
        Some(DndStatusRowView {
            title: "Do Not Disturb unavailable",
            subtitle: status
                .detail
                .clone()
                .unwrap_or_else(|| UNSUPPORTED_DND_DETAIL.to_string()),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    } else if status.is_error {
        Some(DndStatusRowView {
            title: "Do Not Disturb error",
            subtitle: status
                .detail
                .clone()
                .unwrap_or_else(|| "Could not update desktop Do Not Disturb.".to_string()),
            icon_name: "dialog-warning-symbolic",
            is_error: true,
        })
    } else {
        status.detail.as_deref().map(|detail| DndStatusRowView {
            title: "Do Not Disturb status",
            subtitle: detail.to_string(),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    };

    DndStatusView {
        enable_sensitive: status.available,
        pause_breaks_sensitive: status.available && prefs.enabled,
        status_row,
    }
}

struct DndWidgets {
    enable_row: adw::SwitchRow,
    pause_breaks_row: adw::SwitchRow,
    status_row: adw::ActionRow,
    status_icon: gtk::Image,
}

impl DndWidgets {
    fn new(initial: &DndPrefs) -> Rc<Self> {
        let enable_row = adw::SwitchRow::builder()
            .title("Do Not Disturb during focus blocks")
            .subtitle("Silence desktop notification banners while a focus block is enforcing")
            .active(initial.enabled)
            .build();
        let pause_breaks_row = adw::SwitchRow::builder()
            .title("Pause Do Not Disturb during breaks")
            .subtitle("Allow desktop notifications again during scheduled or manual breaks")
            .active(initial.pause_during_breaks)
            .build();
        let status_row = adw::ActionRow::builder()
            .title("Do Not Disturb status")
            .visible(false)
            .build();
        let status_icon = decorative_image();
        status_icon.set_valign(gtk::Align::Center);
        status_row.add_prefix(&status_icon);

        Rc::new(Self {
            enable_row,
            pause_breaks_row,
            status_row,
            status_icon,
        })
    }

    fn apply(&self, ctx: &Ctx, status: &DndStatus, state: &RefCell<DndPrefs>) {
        // Drop the RefCell borrow before updating GTK widgets.
        let view = build_dnd_status_view(status, &state.borrow());
        self.apply_view(ctx, &view);
    }

    fn apply_view(&self, ctx: &Ctx, view: &DndStatusView) {
        self.enable_row.set_sensitive(view.enable_sensitive);
        self.pause_breaks_row
            .set_sensitive(view.pause_breaks_sensitive);

        match &view.status_row {
            Some(row) => {
                self.status_row.set_visible(true);
                self.status_row.set_title(row.title);
                self.status_row.set_subtitle(&row.subtitle);
                self.status_icon.set_icon_name(Some(row.icon_name));
                if row.is_error {
                    self.status_icon.add_css_class("error");
                } else {
                    self.status_icon.remove_css_class("error");
                }
            }
            None => {
                self.status_row.set_visible(false);
            }
        }

        let announcement = dnd_status_announcement(view.status_row.as_ref());
        if announcement.alert {
            ctx.announce_alert(
                DND_STATUS_ANNOUNCE_KEY,
                &announcement.state_key,
                announcement.message.as_deref(),
                announcement.priority,
            );
        } else {
            ctx.announce_change(
                DND_STATUS_ANNOUNCE_KEY,
                &announcement.state_key,
                announcement.message.as_deref(),
                announcement.priority,
            );
        }
    }
}

fn update_dnd_prefs(
    ctx: &Ctx,
    state: &Rc<RefCell<DndPrefs>>,
    mutate: impl FnOnce(&mut DndPrefs) -> bool,
) -> bool {
    let next = {
        let mut guard = state.borrow_mut();
        if !mutate(&mut guard) {
            return false;
        }
        guard.clone()
    };
    ctx.dnd.update_prefs(next);
    true
}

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
                "Desktop warnings before a scheduled block starts or a break ends, and automatic \
                 OS Do Not Disturb while focus blocks are enforcing. Enter comma-separated \
                 warning minutes (for example, 5, 1), or leave empty to turn warnings off.",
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

        let initial_dnd = prefs::load_dnd();
        let dnd_state = Rc::new(RefCell::new(initial_dnd.clone()));
        let dnd_widgets = DndWidgets::new(&initial_dnd);
        group.add(&dnd_widgets.enable_row);
        group.add(&dnd_widgets.pause_breaks_row);
        group.add(&dnd_widgets.status_row);

        dnd_widgets.apply(ctx, &ctx.dnd.status(), &dnd_state);

        {
            let widgets = dnd_widgets.clone();
            let state = dnd_state.clone();
            let ctx_weak = Rc::downgrade(ctx);
            ctx.dnd.subscribe(move |status| {
                if let Some(ctx) = ctx_weak.upgrade() {
                    widgets.apply(&ctx, status, &state);
                }
            });
        }

        {
            let state = dnd_state.clone();
            let ctx = ctx.clone();
            let widgets = dnd_widgets.clone();
            dnd_widgets.enable_row.connect_active_notify(move |row| {
                let active = row.is_active();
                if update_dnd_prefs(&ctx, &state, |prefs| {
                    if prefs.enabled == active {
                        return false;
                    }
                    prefs.enabled = active;
                    true
                }) {
                    widgets.apply(&ctx, &ctx.dnd.status(), &state);
                }
            });
        }

        {
            let state = dnd_state.clone();
            let ctx = ctx.clone();
            let widgets = dnd_widgets.clone();
            dnd_widgets
                .pause_breaks_row
                .connect_active_notify(move |row| {
                    let active = row.is_active();
                    if update_dnd_prefs(&ctx, &state, |prefs| {
                        if prefs.pause_during_breaks == active {
                            return false;
                        }
                        prefs.pause_during_breaks = active;
                        true
                    }) {
                        widgets.apply(&ctx, &ctx.dnd.status(), &state);
                    }
                });
        }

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
