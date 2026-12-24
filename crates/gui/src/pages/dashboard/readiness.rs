//! Dismissible first-run protection readiness card on the Focus page.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{Capabilities, Status};

use crate::a11y;
use crate::prefs;
use crate::util::{
    decorative_icon, decorative_image, glib_escape, rebuild_listbox, set_row_key,
    set_visible_with_fallback, text_button_labeled,
};
use crate::window::Ctx;

use super::state::{ReadinessCardState, derive_readiness_card_state};

pub(super) struct SetupReadinessCard {
    root: gtk::Box,
    browser_row: adw::ActionRow,
    browser_icon: gtk::Image,
    extension_row: adw::ActionRow,
    extension_icon: gtk::Image,
    https_row: adw::ActionRow,
    warnings_list: gtk::ListBox,
    dismissed: Rc<Cell<bool>>,
    fallbacks: Rc<RefCell<Vec<gtk::Widget>>>,
    prev_state: RefCell<Option<ReadinessCardState>>,
}

impl SetupReadinessCard {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let dismissed = Rc::new(Cell::new(prefs::load_setup_checklist_dismissed()));
        let fallbacks: Rc<RefCell<Vec<gtk::Widget>>> = Rc::new(RefCell::new(Vec::new()));

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .build();

        let title = a11y::heading_label("Protection readiness", 2, "heading");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);

        let description = gtk::Label::builder()
            .label(
                "Check browser policy status and optional network protections before your first \
                 session.",
            )
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(46)
            .css_classes(["muted-text", "caption"])
            .build();

        let text_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        text_box.append(&title);
        text_box.append(&description);

        let actions = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .valign(gtk::Align::Center)
            .build();

        let open_settings_btn = text_button_labeled("Open Settings", &["flat"], "Open Settings");
        {
            let ctx = ctx.clone();
            open_settings_btn.connect_clicked(move |_| ctx.go_settings_tab("protection"));
        }
        let dismiss_btn =
            text_button_labeled("Dismiss", &["flat"], "Dismiss protection readiness card");
        {
            let dismissed = dismissed.clone();
            let fallbacks = fallbacks.clone();
            let root_weak = root.downgrade();
            dismiss_btn.connect_clicked(move |_| {
                dismissed.set(true);
                prefs::save_setup_checklist_dismissed(true);
                if let Some(root) = root_weak.upgrade() {
                    let fb = fallbacks.borrow();
                    let refs: Vec<&gtk::Widget> = fb.iter().collect();
                    set_visible_with_fallback(&root, false, &refs);
                }
            });
        }
        actions.append(&open_settings_btn);
        actions.append(&dismiss_btn);

        let header = adw::WrapBox::builder()
            .child_spacing(12)
            .line_spacing(6)
            .build();
        header.append(&text_box);
        header.append(&actions);
        root.append(&header);

        a11y::label_container(&root, gtk::AccessibleRole::Group, &title);
        a11y::set_described_by(&root, &[description.upcast_ref()]);

        let group = adw::PreferencesGroup::new();

        let browser_row = adw::ActionRow::builder()
            .title("Browser protection")
            .build();
        browser_row.add_css_class("property");
        let browser_icon = decorative_image();
        browser_row.add_prefix(&browser_icon);
        group.add(&browser_row);

        let extension_row = adw::ActionRow::builder().title("Browser extension").build();
        extension_row.add_css_class("property");
        let extension_icon = decorative_image();
        extension_icon.set_icon_name(Some("security-low-symbolic"));
        extension_row.add_prefix(&extension_icon);
        group.add(&extension_row);

        let https_row = adw::ActionRow::builder()
            .title("Filter all web traffic")
            .subtitle(
                "Off by default. Turn it on under Website blocking in Settings to block websites \
                 across Flatpaks, custom DNS, and direct IP connections.",
            )
            .build();
        https_row.add_prefix(&decorative_icon("security-medium-symbolic"));
        https_row.set_visible(false);
        group.add(&https_row);

        let warnings_list = gtk::ListBox::new();
        warnings_list.add_css_class("boxed-list");
        warnings_list.set_selection_mode(gtk::SelectionMode::None);
        warnings_list.set_margin_top(12);
        warnings_list.set_visible(false);
        group.add(&warnings_list);

        root.append(&group);

        Self {
            root,
            browser_row,
            browser_icon,
            extension_row,
            extension_icon,
            https_row,
            warnings_list,
            dismissed,
            fallbacks,
            prev_state: RefCell::new(None),
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub(super) fn set_focus_fallbacks(&self, fallbacks: Vec<gtk::Widget>) {
        *self.fallbacks.borrow_mut() = fallbacks;
    }

    pub(super) fn update(&self, status: &Status, caps: &Capabilities) {
        let state = derive_readiness_card_state(self.dismissed.get(), status, caps);
        if self.prev_state.borrow().as_ref() == Some(&state) {
            return;
        }
        let warnings_changed =
            self.prev_state.borrow().as_ref().is_none_or(|prev| {
                !prev.visible || prev.browser_warnings != state.browser_warnings
            });
        *self.prev_state.borrow_mut() = Some(state.clone());

        if !state.visible {
            let fb = self.fallbacks.borrow();
            let refs: Vec<&gtk::Widget> = fb.iter().collect();
            set_visible_with_fallback(&self.root, false, &refs);
            return;
        }

        self.root.set_visible(true);
        self.browser_icon.set_icon_name(Some(state.browser_icon));
        self.browser_row
            .set_subtitle(&glib_escape(&state.browser_summary));
        self.extension_icon
            .set_icon_name(Some(state.extension_icon));
        self.extension_row
            .set_subtitle(&glib_escape(&state.extension_summary));
        set_visible_with_fallback(
            &self.https_row,
            state.show_https_filter_hint,
            &[self.browser_row.upcast_ref()],
        );

        if warnings_changed {
            rebuild_listbox(
                &self.warnings_list,
                &[self.browser_row.upcast_ref()],
                |list| {
                    list.set_visible(!state.browser_warnings.is_empty());
                    for (title, detail) in &state.browser_warnings {
                        let row = adw::ActionRow::builder()
                            .title(glib_escape(title))
                            .subtitle(glib_escape(detail))
                            .build();
                        set_row_key(&row, title);
                        row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                        list.append(&row);
                    }
                },
            );
        }
    }
}
