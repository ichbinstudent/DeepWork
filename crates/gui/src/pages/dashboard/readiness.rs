//! The first-run card on the Focus page about what is protected.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{Capabilities, Status};
use gtk::pango::WrapMode;
use gtk::{AccessibleRole, Align};

use crate::util::{
    boxed_list, decorative_icon, decorative_image, glib_escape, rebuild_listbox, set_row_key,
    set_visible_with_fallback, text_button_labeled, vbox, wrap_label,
};
use crate::window::Ctx;
use crate::{a11y, prefs};

use super::focus::Landmarks;
use super::state::{ReadinessCardState, derive_readiness_card_state};

pub(super) struct ReadinessCard {
    pub root: gtk::Box,
    browser_row: adw::ActionRow,
    browser_icon: gtk::Image,
    extension_row: adw::ActionRow,
    extension_icon: gtk::Image,
    https_row: adw::ActionRow,
    warnings_list: gtk::ListBox,
    dismissed: Rc<Cell<bool>>,
    page: Landmarks,
    shown: RefCell<Option<ReadinessCardState>>,
}

fn hide(root: &gtk::Box, page: &Landmarks) {
    let fallbacks = widgets![page.create, page.running, page.others, page.new];
    set_visible_with_fallback(root, false, &fallbacks);
}

impl ReadinessCard {
    pub(super) fn new(ctx: &Rc<Ctx>, page: &Landmarks) -> Self {
        let dismissed = Rc::new(Cell::new(prefs::load_setup_checklist_dismissed()));
        let root = vbox(12).visible(false).build();

        let title = a11y::heading_label("Protection readiness", 2, "heading");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(WrapMode::WordChar);
        let description = wrap_label("What DeepWork can protect on this computer.")
            .max_width_chars(46)
            .css_classes(["muted-text", "caption"])
            .build();
        let text = vbox(4).valign(Align::Center).hexpand(true).build();
        append!(text; title, description);

        let settings = text_button_labeled("Open Settings", &["flat"], "Open Settings");
        settings.connect_clicked(with!([ctx], move |_| ctx.go_settings_tab("protection")));
        let label = "Dismiss protection readiness card";
        let dismiss = text_button_labeled("Dismiss", &["flat"], label);
        let root_weak = root.downgrade();
        dismiss.connect_clicked(with!([dismissed, page], move |_| {
            dismissed.set(true);
            prefs::save_setup_checklist_dismissed(true);
            if let Some(root) = root_weak.upgrade() {
                hide(&root, &page);
            }
        }));
        let actions = adw::WrapBox::builder().child_spacing(6).line_spacing(6);
        let actions = actions.valign(Align::Center).build();
        append!(actions; settings, dismiss);

        let header = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(6)
            .build();
        append!(header; text, actions);
        root.append(&header);
        a11y::label_container(&root, AccessibleRole::Group, &title);
        a11y::set_described_by(&root, &[description.upcast_ref()]);

        let group = adw::PreferencesGroup::new();
        let row = |title: &str| {
            let row = adw::ActionRow::builder().title(title).build();
            row.add_css_class("property");
            let icon = decorative_image();
            row.add_prefix(&icon);
            group.add(&row);
            (row, icon)
        };
        let (browser_row, browser_icon) = row("Browser protection");
        let (extension_row, extension_icon) = row("Browser extension");
        let https_row = adw::ActionRow::builder()
            .title("Filter all web traffic")
            .subtitle(
                "Off by default. Turn it on under Website blocking in Settings to block websites \
                 across Flatpaks, custom DNS, and direct IP connections.",
            )
            .visible(false)
            .build();
        https_row.add_prefix(&decorative_icon("security-medium-symbolic"));
        group.add(&https_row);
        let warnings_list = boxed_list("Protection warnings");
        warnings_list.set_margin_top(12);
        warnings_list.set_visible(false);
        group.add(&warnings_list);
        root.append(&group);

        let (page, shown) = (page.clone(), RefCell::default());
        Self {
            root,
            browser_row,
            browser_icon,
            extension_row,
            extension_icon,
            https_row,
            warnings_list,
            dismissed,
            page,
            shown,
        }
    }

    pub(super) fn update(&self, status: &Status, caps: &Capabilities) {
        let state = derive_readiness_card_state(self.dismissed.get(), status, caps);
        let before = self.shown.replace(Some(state.clone()));
        if before.as_ref() == Some(&state) {
            return;
        }
        if !state.visible {
            return hide(&self.root, &self.page);
        }
        self.root.set_visible(true);
        self.browser_icon.set_icon_name(Some(state.browser_icon));
        self.browser_row
            .set_subtitle(&glib_escape(&state.browser_summary));
        self.extension_icon
            .set_icon_name(Some(state.extension_icon));
        self.extension_row
            .set_subtitle(&glib_escape(&state.extension_summary));
        let fallback = widgets![self.browser_row];
        set_visible_with_fallback(&self.https_row, state.show_https_filter_hint, &fallback);
        if before.is_some_and(|b| b.visible && b.browser_warnings == state.browser_warnings) {
            return;
        }
        rebuild_listbox(&self.warnings_list, &fallback, |list| {
            list.set_visible(!state.browser_warnings.is_empty());
            for (title, detail) in &state.browser_warnings {
                let row = adw::ActionRow::builder().title(glib_escape(title));
                let row = row.subtitle(glib_escape(detail)).build();
                set_row_key(&row, title);
                row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                list.append(&row);
            }
        });
    }
}
