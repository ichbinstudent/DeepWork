//! "Hardcore mode" status and open-session warnings section.

use gtk::AccessibleAnnouncementPriority;
use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::Status;

use crate::util::{decorative_icon, rebuild_listbox, set_row_key, set_visible_with_fallback};
use crate::window::Ctx;

pub(super) struct HardcoreSection {
    group: adw::PreferencesGroup,
    row: adw::ActionRow,
    warnings: gtk::ListBox,
    prev_warnings: RefCell<Option<Vec<String>>>,
    fallbacks: Vec<gtk::Widget>,
}

impl HardcoreSection {
    pub(super) fn new(fallbacks: Vec<gtk::Widget>) -> Self {
        // Only shown while a hardcore block runs.
        let group = adw::PreferencesGroup::builder()
            .title("Hardcore mode")
            .build();
        let row = adw::ActionRow::builder()
            .title("Administrator rights are off")
            .build();
        row.add_prefix(&decorative_icon("changes-prevent-symbolic"));
        group.add(&row);

        let warnings = gtk::ListBox::new();
        warnings.add_css_class("boxed-list");
        crate::a11y::set_label(&warnings, "Warnings");
        warnings.set_selection_mode(gtk::SelectionMode::None);
        warnings.set_margin_top(12);
        group.add(&warnings);

        Self {
            group,
            row,
            warnings,
            prev_warnings: RefCell::new(None),
            fallbacks,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, ctx: &Rc<Ctx>, status: &Status) {
        let hc = &status.hardcore;
        let hc_active = hc.until > status.now;
        let fallback_refs: Vec<&gtk::Widget> = self.fallbacks.iter().collect();
        set_visible_with_fallback(&self.group, hc_active, &fallback_refs);
        let hc_until = deepwork_core::format_time(hc.until);
        let hc_subtitle = format!(
            "Nobody can use sudo, su, pkexec or admin passwords until {hc_until}{}.",
            if status.net.tunnels_blocked {
                ". VPN tunnels are refused"
            } else {
                ""
            }
        );
        self.row.set_subtitle(&hc_subtitle);
        if hc_active {
            ctx.announce_change(
                "hardcore_state",
                &format!("active:{hc_until}:{}", status.net.tunnels_blocked),
                Some(&format!("Hardcore mode active. {hc_subtitle}")),
                AccessibleAnnouncementPriority::Medium,
            );
        } else {
            ctx.announce_change(
                "hardcore_state",
                "inactive",
                Some("Hardcore mode ended."),
                AccessibleAnnouncementPriority::Medium,
            );
        }
        if self.prev_warnings.borrow().as_deref() != Some(hc.warnings.as_slice()) {
            *self.prev_warnings.borrow_mut() = Some(hc.warnings.clone());
            let mut warning_fallbacks = Vec::with_capacity(self.fallbacks.len() + 1);
            warning_fallbacks.push(self.row.upcast_ref());
            warning_fallbacks.extend(self.fallbacks.iter());
            rebuild_listbox(&self.warnings, &warning_fallbacks, |list| {
                list.set_visible(!hc.warnings.is_empty());
                for w in &hc.warnings {
                    let row = adw::ActionRow::builder()
                        .title("Still open")
                        .subtitle(gtk::glib::markup_escape_text(w).as_str())
                        .build();
                    set_row_key(&row, w);
                    row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                    list.append(&row);
                }
            });
        }
        if hc_active && !hc.warnings.is_empty() {
            let state = hc.warnings.join("\n");
            let msg = format!("Warning: still open: {}", hc.warnings.join(". "));
            ctx.announce_alert(
                "hardcore_warnings",
                &state,
                Some(&msg),
                AccessibleAnnouncementPriority::High,
            );
        } else {
            ctx.record_announcement_state("hardcore_warnings", "");
        }
    }
}
