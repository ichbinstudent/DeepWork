//! Keyboard focus tracking, restoration, and dialog focus helpers.

use adw::prelude::*;

use super::lists::focus_row_default;

/// Returns true if `widget` or any of its descendants currently holds root keyboard focus.
pub fn has_focus_within(widget: &impl IsA<gtk::Widget>) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    let Some(focused) = target.root().and_then(|r| r.focus()) else {
        return false;
    };
    focused == *target || focused.is_ancestor(target)
}

/// Captures whether keyboard focus sits inside a widget (or set of widgets) before
/// disabling it for an async request, and restores focus when re-enabled without
/// stealing focus if the user moved to another control in the meantime.
#[derive(Clone)]
pub struct AsyncFocusGuard {
    target: gtk::glib::WeakRef<gtk::Widget>,
    had_focus: bool,
}

impl AsyncFocusGuard {
    /// Capture focus state for `target` before calling `set_sensitive(false)`.
    pub fn capture(target: &impl IsA<gtk::Widget>) -> Self {
        let widget = target.upcast_ref::<gtk::Widget>();
        Self {
            target: widget.downgrade(),
            had_focus: has_focus_within(widget),
        }
    }

    /// Capture whether focus sits inside any widget in `watched`, restoring to
    /// `restore_target` when re-enabled.
    pub fn capture_any(watched: &[&gtk::Widget], restore_target: &impl IsA<gtk::Widget>) -> Self {
        Self {
            target: restore_target.upcast_ref::<gtk::Widget>().downgrade(),
            had_focus: watched.iter().any(|w| has_focus_within(*w)),
        }
    }

    /// Returns true if focus sat within the guarded widget(s) when captured.
    #[cfg(test)]
    pub(crate) fn had_focus(&self) -> bool {
        self.had_focus
    }

    /// Restore focus to `target` if it originally held focus and root focus is
    /// currently absent (or remains on `target` itself).
    pub fn restore_to(&self, target: &impl IsA<gtk::Widget>) -> bool {
        if !self.had_focus {
            return false;
        }
        let target = target.upcast_ref::<gtk::Widget>();
        let can_restore = match target.root().and_then(|r| r.focus()) {
            None => true,
            Some(focused) => focused == *target || focused.is_ancestor(target),
        };
        can_restore && focus_widget(target)
    }

    /// Restore focus to the captured target widget if it originally held focus
    /// and root focus is currently absent (or remains on the target itself).
    pub fn restore(&self) -> bool {
        let Some(target) = self.target.upgrade() else {
            return false;
        };
        self.restore_to(&target)
    }
}

pub(super) fn focus_widget(w: &gtk::Widget) -> bool {
    w.is_visible() && w.is_sensitive() && w.grab_focus()
}

pub(super) fn focus_fallback(w: &gtk::Widget) -> bool {
    if !w.is_visible() || !w.is_sensitive() {
        return false;
    }
    if let Some(list) = w.downcast_ref::<gtk::ListBox>() {
        let mut i = 0;
        while let Some(row) = list.row_at_index(i) {
            if focus_row_default(&row) {
                return true;
            }
            i += 1;
        }
        return false;
    }
    focus_widget(w)
}

/// Set `widget`'s visibility, moving focus to the first visible, sensitive fallback
/// when hiding a widget that currently contains keyboard focus.
pub fn set_visible_with_fallback(
    widget: &impl IsA<gtk::Widget>,
    visible: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    if visible {
        target.set_visible(true);
        return false;
    }
    let had_focus = has_focus_within(target);
    target.set_visible(false);
    if !had_focus {
        return false;
    }
    for fb in fallbacks {
        if focus_fallback(fb) {
            return true;
        }
    }
    false
}

/// Set `widget`'s sensitivity, moving focus to the first visible, sensitive fallback
/// when disabling a widget that currently contains keyboard focus.
pub fn set_sensitive_with_fallback(
    widget: &impl IsA<gtk::Widget>,
    sensitive: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    if sensitive {
        target.set_sensitive(true);
        return false;
    }
    let had_focus = has_focus_within(target);
    target.set_sensitive(false);
    if !had_focus {
        return false;
    }
    for fb in fallbacks {
        if focus_fallback(fb) {
            return true;
        }
    }
    false
}

/// Present an `adw::Dialog` with explicit initial focus on `initial`, and restore
/// focus to whichever widget was focused in `parent` when the dialog closes (if it
/// remains visible and sensitive).
pub fn present_dialog_with_focus(
    dialog: &adw::Dialog,
    parent: &impl IsA<gtk::Widget>,
    initial: Option<&impl IsA<gtk::Widget>>,
) {
    let parent_widget = parent.upcast_ref::<gtk::Widget>();
    let trigger_weak = parent_widget
        .root()
        .and_then(|r| r.focus())
        .map(|w| w.downgrade());

    if let Some(target) = initial {
        dialog.set_focus(Some(target));
    }

    if let Some(trigger_weak) = trigger_weak {
        dialog.connect_closed(move |_| {
            let trigger_weak = trigger_weak.clone();
            gtk::glib::idle_add_local_once(move || {
                if let Some(trigger) = trigger_weak.upgrade()
                    && trigger.is_visible()
                    && trigger.is_sensitive()
                    && trigger.is_mapped()
                {
                    let can_restore = match trigger.root().and_then(|r| r.focus()) {
                        None => true,
                        Some(focused) => focused == trigger || focused.is_ancestor(&trigger),
                    };
                    if can_restore {
                        let _ = trigger.grab_focus();
                    }
                }
            });
        });
    }

    dialog.present(Some(parent_widget));

    if let Some(target) = initial {
        let target_weak = target.upcast_ref::<gtk::Widget>().downgrade();
        let _ = target.grab_focus();
        gtk::glib::idle_add_local_once(move || {
            if let Some(target) = target_weak.upgrade()
                && target.is_visible()
                && target.is_sensitive()
                && target.is_mapped()
                && !has_focus_within(&target)
            {
                let _ = target.grab_focus();
            }
        });
    }
}

#[cfg(test)]
mod tests;
