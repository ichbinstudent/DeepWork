//! Persistent inline form validation errors and status banners.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use super::focus::{focus_widget, has_focus_within};
use super::widgets::icon_button_labeled;

/// Persistent inline form validation error bound to a GTK4 widget.
///
/// Manages `.error` styling, `AccessibleState::Invalid`,
/// `AccessibleRelation::ErrorMessage`, GTK 4.14 `Accessible::announce`, and a
/// visible inline message with a `dialog-error-symbolic` icon so errors never
/// rely on color alone or auto-dismissing toasts.
#[derive(Clone)]
pub struct FormError {
    target: Rc<RefCell<Option<gtk::Widget>>>,
    container: gtk::Box,
    label: gtk::Label,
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
        let icon = gtk::Image::builder()
            .icon_name("dialog-error-symbolic")
            .valign(gtk::Align::Start)
            .margin_top(2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(36)
            .css_classes(["caption"])
            .build();
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .visible(false)
            .css_classes(["form-error"])
            .build();
        container.append(&icon);
        container.append(&label);
        Self {
            target: Rc::new(RefCell::new(None)),
            container,
            label,
        }
    }

    /// The inline error container to pack below the field or preferences group.
    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Wrap the inline error in a non-interactive `adw::PreferencesRow` whose
    /// visibility tracks the error, so it can be placed between rows inside an
    /// `adw::PreferencesGroup` in exact visual and reading order.
    pub fn list_row(&self) -> adw::PreferencesRow {
        let row = adw::PreferencesRow::builder()
            .activatable(false)
            .selectable(false)
            .focusable(false)
            .visible(self.container.get_visible())
            .child(&self.container)
            .css_classes(["form-error-row"])
            .build();
        let row_ref = row.clone();
        self.container.connect_visible_notify(move |c| {
            row_ref.set_visible(c.get_visible());
        });
        row
    }

    /// Returns true if the error is currently visible with the exact same message.
    pub fn is_showing(&self, message: &str) -> bool {
        self.container.is_visible() && self.label.label() == message
    }

    /// Show `message`, mark any bound target invalid, link `ErrorMessage`, and announce it.
    pub fn set(&self, message: &str) {
        self.label.set_label(message);
        self.container.set_visible(true);
        if let Some(target) = self.target.borrow().as_ref() {
            target.add_css_class("error");
            let a11y_targets = accessibility_targets(target);
            for widget in &a11y_targets {
                widget.update_state(&[gtk::accessible::State::Invalid(
                    gtk::AccessibleInvalidState::True,
                )]);
                widget.update_relation(&[gtk::accessible::Relation::ErrorMessage(&[self
                    .label
                    .upcast_ref()])]);
            }
            // Announce once on the primary focusable control (delegate if present).
            let announcer = a11y_targets.last().unwrap_or(target);
            crate::announce::announce_widget(
                announcer,
                message,
                gtk::AccessibleAnnouncementPriority::High,
            );
        } else if self.container.is_mapped() {
            crate::announce::announce_widget(
                &self.container,
                message,
                gtk::AccessibleAnnouncementPriority::High,
            );
        } else if let Some(root) = self.container.root() {
            crate::announce::announce_widget(
                &root,
                message,
                gtk::AccessibleAnnouncementPriority::High,
            );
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
        self.label.set_label("");
        self.container.set_visible(false);
    }

    /// Automatically clear the error whenever `editable`'s text changes.
    pub fn clear_on_changed(&self, editable: &impl IsA<gtk::Editable>) {
        let error = self.clone();
        editable.connect_changed(move |_| error.clear());
    }
}

/// Persistent dismissible inline status banner for multi-part summaries and
/// non-error form feedback that must not auto-dismiss.
///
/// Renders an informational icon, wrapping status text, and an explicit dismiss
/// button, and announces updates politely via GTK 4.14 `Accessible::announce`.
#[derive(Clone)]
pub struct FormStatus {
    container: gtk::Box,
    label: gtk::Label,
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
        let icon = gtk::Image::builder()
            .icon_name("dialog-information-symbolic")
            .valign(gtk::Align::Start)
            .margin_top(2)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(48)
            .css_classes(["caption"])
            .build();
        let dismiss =
            icon_button_labeled("window-close-symbolic", "Dismiss", "Dismiss status message");
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["form-status"])
            .build();
        container.append(&icon);
        container.append(&label);
        container.append(&dismiss);
        let status = Self {
            container,
            label,
            dismiss_focus_fallback: Rc::new(RefCell::new(None)),
        };
        {
            let status = status.clone();
            dismiss.connect_clicked(move |_| {
                let had_focus = has_focus_within(&status.container);
                status.clear();
                if had_focus && let Some(fallback) = status.dismiss_focus_fallback.borrow().as_ref()
                {
                    focus_widget(fallback);
                }
            });
        }
        status
    }

    /// Set a widget to receive keyboard focus if the banner is dismissed while focused.
    pub fn set_dismiss_focus_fallback(&self, widget: &impl IsA<gtk::Widget>) {
        *self.dismiss_focus_fallback.borrow_mut() = Some(widget.clone().upcast());
    }

    /// The inline status container to pack inside the form or preferences group.
    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Returns true if the banner is currently visible with the exact same message.
    #[cfg(test)]
    pub fn is_showing(&self, message: &str) -> bool {
        self.container.is_visible() && self.label.label() == message
    }

    /// Show `message` persistently and announce it politely to assistive technologies.
    pub fn set(&self, message: &str) {
        self.label.set_label(message);
        self.container.set_visible(true);
        crate::announce::announce_widget(
            &self.container,
            message,
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    /// Hide the inline status banner and clear its text.
    pub fn clear(&self) {
        self.label.set_label("");
        self.container.set_visible(false);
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
