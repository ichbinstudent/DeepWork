//! Persistent inline form validation errors and status banners.

use crate::util::hbox;
use gtk::{AccessibleAnnouncementPriority, AccessibleRole, Align};
use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::focus::{focus_widget, has_focus_within};
use super::widgets::{decorative_icon, icon_button_labeled, start_label};

/// A box with an icon and a message, hidden at first.
#[derive(Clone)]
pub struct Notice {
    pub widget: gtk::Box,
    pub icon: gtk::Image,
    label: gtk::Label,
}

impl Notice {
    fn new(icon: &str, spacing: i32, width: i32, class: &str) -> Self {
        let icon = decorative_icon(icon);
        icon.set_valign(Align::Start);
        icon.set_margin_top(2);
        let label = start_label("").wrap(true).hexpand(true);
        let label = label
            .max_width_chars(width)
            .css_classes(["caption"])
            .build();
        let widget = hbox(spacing).visible(false).css_classes([class]).build();
        append!(widget; icon, label);
        Self {
            widget,
            icon,
            label,
        }
    }

    /// One that isn't about an error.
    pub fn status(icon: &str) -> Self {
        let notice = Self::new(icon, 8, 48, "form-status");
        notice.widget.set_accessible_role(AccessibleRole::Status);
        notice
    }

    pub fn show(&self, message: &str) {
        self.label.set_label(message);
        self.widget.set_visible(true);
    }

    pub fn hide(&self) {
        self.label.set_label("");
        self.widget.set_visible(false);
    }

    pub fn is_showing(&self, message: &str) -> bool {
        self.widget.is_visible() && self.label.label() == message
    }
}

/// Persistent inline form validation error bound to a GTK4 widget.
///
/// Manages `.error` styling, `AccessibleState::Invalid`,
/// `AccessibleRelation::ErrorMessage`, GTK 4.14 `Accessible::announce`, and a
/// visible inline message with a `dialog-error-symbolic` icon so errors never
/// rely on color alone or auto-dismissing toasts.
#[derive(Clone)]
pub struct FormError {
    target: Rc<RefCell<Option<gtk::Widget>>>,
    notice: Notice,
}

impl FormError {
    /// Create an inline error bound to `target`.
    pub fn new(target: &impl IsA<gtk::Widget>) -> Self {
        let error = Self::unbound();
        *error.target.borrow_mut() = Some(target.clone().upcast());
        error
    }

    /// Create an inline error whose target widget is chosen when `set_for` is called.
    pub fn unbound() -> Self {
        Self {
            target: Rc::default(),
            notice: Notice::new("dialog-error-symbolic", 6, 36, "form-error"),
        }
    }

    /// The inline error container to pack below the field or preferences group.
    pub fn widget(&self) -> &gtk::Box {
        &self.notice.widget
    }

    /// Wrap the inline error in a non-interactive `adw::PreferencesRow` whose
    /// visibility tracks the error, so it can be placed between rows inside an
    /// `adw::PreferencesGroup` in exact visual and reading order.
    pub fn list_row(&self) -> adw::PreferencesRow {
        let row = adw::PreferencesRow::builder()
            .activatable(false)
            .selectable(false)
            .focusable(false)
            .visible(self.notice.widget.get_visible())
            .child(&self.notice.widget)
            .css_classes(["form-error-row"])
            .build();
        self.notice
            .widget
            .connect_visible_notify(with!([row], move |c| {
                row.set_visible(c.get_visible());
            }));
        row
    }

    /// Returns true if the error is currently visible with the exact same message.
    pub fn is_showing(&self, message: &str) -> bool {
        self.notice.is_showing(message)
    }

    /// Show `message` if there is one, without saying it again.
    pub fn show(&self, message: Option<&str>) {
        match message {
            Some(message) if self.is_showing(message) => {}
            Some(message) => self.set(message),
            None => self.clear(),
        }
    }

    /// Whether the error belongs to a widget.
    pub fn is_bound(&self) -> bool {
        self.target.borrow().is_some()
    }

    /// Show `message`, mark any bound target invalid, link `ErrorMessage`, and announce it.
    pub fn set(&self, message: &str) {
        self.notice.show(message);
        if let Some(target) = self.target.borrow().as_ref() {
            target.add_css_class("error");
            let a11y_targets = accessibility_targets(target);
            for widget in &a11y_targets {
                widget.update_state(&[gtk::accessible::State::Invalid(
                    gtk::AccessibleInvalidState::True,
                )]);
                widget.update_relation(&[gtk::accessible::Relation::ErrorMessage(&[self
                    .notice
                    .label
                    .upcast_ref()])]);
            }
            // Announce once on the primary focusable control (delegate if present).
            let announcer = a11y_targets.last().unwrap_or(target);
            crate::announce::announce_widget(
                announcer,
                message,
                AccessibleAnnouncementPriority::High,
            );
        } else if self.notice.widget.is_mapped() {
            crate::announce::announce_widget(
                &self.notice.widget,
                message,
                AccessibleAnnouncementPriority::High,
            );
        } else if let Some(root) = self.notice.widget.root() {
            crate::announce::announce_widget(&root, message, AccessibleAnnouncementPriority::High);
        }
    }

    /// Bind `target` (clearing any previously bound target) and show `message`.
    pub fn set_for(&self, target: &impl IsA<gtk::Widget>, message: &str) {
        let next: gtk::Widget = target.clone().upcast();
        let changed = self.target.borrow().as_ref() != Some(&next);
        if changed {
            self.clear();
            *self.target.borrow_mut() = Some(next);
        }
        self.set(message);
    }

    /// Hide the inline error and reset `.error`, `Invalid` state, and `ErrorMessage` relation.
    pub fn clear(&self) {
        if let Some(target) = self.target.borrow().as_ref() {
            target.remove_css_class("error");
            for widget in accessibility_targets(target) {
                widget.reset_state(gtk::AccessibleState::Invalid);
                widget.reset_relation(gtk::AccessibleRelation::ErrorMessage);
            }
        }
        self.notice.hide();
    }

    /// Automatically clear the error whenever `editable`'s text changes.
    pub fn clear_on_changed(&self, editable: &impl IsA<gtk::Editable>) {
        editable.connect_changed(with!([error = self], move |_| error.clear()));
    }
}

/// Persistent dismissible inline status banner for multi-part summaries and
/// non-error form feedback that must not auto-dismiss.
///
/// Renders an informational icon, wrapping status text, and an explicit dismiss
/// button, and announces updates politely via GTK 4.14 `Accessible::announce`.
#[derive(Clone)]
pub struct FormStatus {
    notice: Notice,
    dismiss_focus_fallback: Rc<RefCell<Option<gtk::Widget>>>,
}

impl Default for FormStatus {
    fn default() -> Self {
        Self::new()
    }
}

impl FormStatus {
    /// Create a hidden inline status banner with a dismiss button.
    pub fn new() -> Self {
        let notice = Notice::status("dialog-information-symbolic");
        let dismiss =
            icon_button_labeled("window-close-symbolic", "Dismiss", "Dismiss status message");
        notice.widget.append(&dismiss);
        let status = Self {
            notice,
            dismiss_focus_fallback: Rc::default(),
        };
        dismiss.connect_clicked(with!([status], move |_| {
            let had_focus = has_focus_within(&status.notice.widget);
            status.clear();
            if had_focus && let Some(fallback) = status.dismiss_focus_fallback.borrow().as_ref() {
                focus_widget(fallback);
            }
        }));
        status
    }

    /// Set a widget to receive keyboard focus if the banner is dismissed while focused.
    pub fn set_dismiss_focus_fallback(&self, widget: &impl IsA<gtk::Widget>) {
        *self.dismiss_focus_fallback.borrow_mut() = Some(widget.clone().upcast());
    }

    /// The inline status container to pack inside the form or preferences group.
    pub fn widget(&self) -> &gtk::Box {
        &self.notice.widget
    }

    /// Returns true if the banner is currently visible with the exact same message.
    #[cfg(test)]
    pub fn is_showing(&self, message: &str) -> bool {
        self.notice.is_showing(message)
    }

    /// Show `message` persistently and announce it politely to assistive technologies.
    pub fn set(&self, message: &str) {
        self.notice.show(message);
        crate::announce::announce_widget(
            &self.notice.widget,
            message,
            AccessibleAnnouncementPriority::Medium,
        );
    }

    /// Hide the inline status banner and clear its text.
    pub fn clear(&self) {
        self.notice.hide();
    }
}

/// Resolve the outer widget plus any internal focusable delegate exposed to
/// AT-SPI / Windows UI Automation (e.g. `GtkText` inside `adw::EntryRow` /
/// `adw::PasswordEntryRow` / `gtk::Entry`, or `GtkSwitch` inside `adw::SwitchRow`).
fn accessibility_targets(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut targets = vec![widget.clone()];
    if let Some(editable) = widget.downcast_ref::<gtk::Editable>()
        && let Some(delegate) = editable.delegate()
    {
        let delegate_widget = delegate.upcast::<gtk::Widget>();
        if !targets.contains(&delegate_widget) {
            targets.push(delegate_widget);
        }
    }
    if let Some(row) = widget.downcast_ref::<adw::ActionRow>()
        && let Some(activatable) = row.activatable_widget()
        && !targets.contains(&activatable)
    {
        targets.push(activatable);
    }
    targets
}

#[cfg(test)]
mod tests;
