//! "Browser protection" enterprise policy status section.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{Capabilities, Status};

use crate::util::{decorative_icon, decorative_image, rebuild_listbox, set_row_key};
use crate::window::Ctx;

use super::display::{BrowserRowDisplay, browser_protection_display};

pub(super) struct BrowserProtectionSection {
    group: adw::PreferencesGroup,
    status_row: adw::ActionRow,
    status_icon: gtk::Image,
    browser_list: gtk::ListBox,
    browser_warnings: gtk::ListBox,
    prev_rows: RefCell<Option<Vec<BrowserRowDisplay>>>,
    prev_warnings: RefCell<Option<Vec<(String, String)>>>,
    prev_error: RefCell<Option<String>>,
}

impl BrowserProtectionSection {
    pub(super) fn new() -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Browser protection")
            .description(
                "Enterprise policies enforce website blocks inside supported browsers and disable \
                 DNS-over-HTTPS while a block runs.",
            )
            .build();
        let status_row = adw::ActionRow::builder().title("Status").build();
        status_row.add_css_class("property");
        let status_icon = decorative_image();
        status_row.add_prefix(&status_icon);
        group.add(&status_row);

        let browser_list = gtk::ListBox::new();
        browser_list.add_css_class("boxed-list");
        crate::a11y::set_label(&browser_list, "Browsers");
        browser_list.set_selection_mode(gtk::SelectionMode::None);
        browser_list.set_margin_top(12);
        browser_list.set_visible(false);
        group.add(&browser_list);

        let browser_warnings = gtk::ListBox::new();
        browser_warnings.add_css_class("boxed-list");
        crate::a11y::set_label(&browser_warnings, "Browser warnings");
        browser_warnings.set_selection_mode(gtk::SelectionMode::None);
        browser_warnings.set_margin_top(12);
        browser_warnings.set_visible(false);
        group.add(&browser_warnings);

        Self {
            group,
            status_row,
            status_icon,
            browser_list,
            browser_warnings,
            prev_rows: RefCell::new(None),
            prev_warnings: RefCell::new(None),
            prev_error: RefCell::new(None),
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, ctx: &Rc<Ctx>, status: &Status, caps: &Capabilities) {
        let bp = &status.browser_policies;
        if *self.prev_error.borrow() != bp.error {
            if let Some(err) = &bp.error {
                eprintln!("deepwork: browser policy error: {err}");
            }
            *self.prev_error.borrow_mut() = bp.error.clone();
        }
        let bp_disp = browser_protection_display(bp, caps);
        self.status_icon.set_icon_name(Some(bp_disp.icon));
        self.status_row
            .set_subtitle(&gtk::glib::markup_escape_text(&bp_disp.summary));
        if self.prev_rows.borrow().as_deref() != Some(bp_disp.rows.as_slice()) {
            *self.prev_rows.borrow_mut() = Some(bp_disp.rows.clone());
            rebuild_listbox(
                &self.browser_list,
                &[self.status_row.upcast_ref()],
                |list| {
                    list.set_visible(!bp_disp.rows.is_empty());
                    for item in &bp_disp.rows {
                        let row = adw::ActionRow::builder()
                            .title(gtk::glib::markup_escape_text(&item.name).as_str())
                            .subtitle(gtk::glib::markup_escape_text(&item.subtitle).as_str())
                            .build();
                        set_row_key(&row, &item.name);
                        row.add_prefix(&decorative_icon(item.icon));
                        list.append(&row);
                    }
                },
            );
        }
        if self.prev_warnings.borrow().as_deref() != Some(bp_disp.warnings.as_slice()) {
            *self.prev_warnings.borrow_mut() = Some(bp_disp.warnings.clone());
            rebuild_listbox(
                &self.browser_warnings,
                &[self.status_row.upcast_ref()],
                |list| {
                    list.set_visible(!bp_disp.warnings.is_empty());
                    for (title, detail) in &bp_disp.warnings {
                        let row = adw::ActionRow::builder()
                            .title(gtk::glib::markup_escape_text(title).as_str())
                            .subtitle(gtk::glib::markup_escape_text(detail).as_str())
                            .build();
                        set_row_key(&row, title);
                        row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                        list.append(&row);
                    }
                },
            );
        }
        if bp_disp.alert {
            ctx.announce_alert(
                "browser_protection",
                &bp_disp.state_key,
                Some(&bp_disp.spoken),
                bp_disp.priority,
            );
        } else {
            ctx.announce_change(
                "browser_protection",
                &bp_disp.state_key,
                Some(&bp_disp.spoken),
                bp_disp.priority,
            );
        }
    }
}
