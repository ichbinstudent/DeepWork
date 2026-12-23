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

    /// Restore focus to the captured target widget, or move focus to the first
    /// visible, sensitive fallback when the target is no longer focusable
    /// (disabled, hidden, or destroyed). Never steals focus if the user already
    /// moved keyboard focus to another widget.
    pub fn restore_or_fallback(&self, fallbacks: &[&gtk::Widget]) -> bool {
        if !self.had_focus {
            return false;
        }
        if self.restore() {
            return true;
        }
        let target = self.target.upgrade();
        let root_focus = target
            .as_ref()
            .and_then(|t| t.root())
            .or_else(|| fallbacks.iter().find_map(|fb| fb.root()))
            .and_then(|r| r.focus());
        let can_restore = match (root_focus, target.as_ref()) {
            (None, _) => true,
            (Some(focused), Some(t)) => focused == *t || focused.is_ancestor(t),
            (Some(_), None) => false,
        };
        if !can_restore {
            return false;
        }
        for fb in fallbacks {
            if focus_fallback(fb) {
                return true;
            }
        }
        false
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
    if focus_widget(w) {
        return true;
    }
    w.child_focus(gtk::DirectionType::TabForward)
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

/// Set an `adw::Banner`'s revealed state, moving focus to the first visible, sensitive
/// fallback when dismissing a banner that currently contains keyboard focus.
pub fn set_banner_revealed_with_fallback(
    banner: &adw::Banner,
    revealed: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    if revealed {
        banner.set_revealed(true);
        return false;
    }
    let had_focus = has_focus_within(banner);
    banner.set_revealed(false);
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

/// Present an `adw::AlertDialog` and defer its response handler and focus restoration
/// until after the dialog's `closed` signal via `idle_add_local_once` so modal teardown
/// finishes and releases root focus first.
///
/// After `on_response` runs, if root focus is still absent, restores focus to the
/// widget that held focus in `parent` before the dialog opened (when still visible,
/// sensitive, and mapped) or to the first focusable widget in `fallbacks`.
pub fn present_alert_dialog_with_focus(
    dialog: &adw::AlertDialog,
    parent: &impl IsA<gtk::Widget>,
    fallbacks: &[&gtk::Widget],
    on_response: impl Fn(&str) + 'static,
) {
    let parent_widget = parent.upcast_ref::<gtk::Widget>();
    let parent_weak = parent_widget.downgrade();
    let trigger_weak = parent_widget
        .root()
        .and_then(|r| r.focus())
        .map(|w| w.downgrade());
    let fallback_weaks: Vec<gtk::glib::WeakRef<gtk::Widget>> =
        fallbacks.iter().map(|w| w.downgrade()).collect();
    let on_response = std::rc::Rc::new(on_response);
    let pending_resp: std::rc::Rc<std::cell::RefCell<Option<String>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));

    {
        let pending_resp = pending_resp.clone();
        dialog.connect_response(None, move |_, resp| {
            *pending_resp.borrow_mut() = Some(resp.to_string());
        });
    }

    dialog.connect_closed(move |d| {
        let close_response = d.close_response().to_string();
        let pending_resp = pending_resp.clone();
        let parent_weak = parent_weak.clone();
        let trigger_weak = trigger_weak.clone();
        let fallback_weaks = fallback_weaks.clone();
        let on_response = on_response.clone();
        gtk::glib::idle_add_local_once(move || {
            // libadwaita closes the dialog before it emits `response`. When
            // animations are off (GTK follows the Windows setting), `closed`
            // runs right away, so only now is the response sure to be known.
            let resp = pending_resp.borrow_mut().take().unwrap_or(close_response);
            on_response(&resp);

            let root_focus = parent_weak
                .upgrade()
                .and_then(|p| p.root())
                .and_then(|r| r.focus());
            let has_valid_focus = root_focus
                .as_ref()
                .is_some_and(|w| w.is_visible() && w.is_sensitive() && w.is_mapped());
            if has_valid_focus {
                return;
            }
            if let Some(trigger) = trigger_weak.and_then(|w| w.upgrade())
                && trigger.is_visible()
                && trigger.is_sensitive()
                && trigger.is_mapped()
                && trigger.grab_focus()
            {
                return;
            }
            for fb_weak in fallback_weaks {
                if let Some(fb) = fb_weak.upgrade()
                    && fb.is_mapped()
                    && focus_fallback(&fb)
                {
                    return;
                }
            }
        });
    });

    dialog.present(Some(parent_widget));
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
