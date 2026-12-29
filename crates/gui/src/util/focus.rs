//! Keyboard focus tracking, restoration, and dialog focus helpers.

use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

use super::lists::{focus_row_default, list_rows};

/// Returns true if `widget` or any of its descendants currently holds root keyboard focus.
pub fn has_focus_within(widget: &impl IsA<gtk::Widget>) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    let Some(focused) = target.root().and_then(|r| r.focus()) else {
        return false;
    };
    is_within(&focused, target)
}

/// Whether `widget` is shown and can take keyboard focus now.
pub fn can_focus(widget: &gtk::Widget) -> bool {
    widget.is_visible() && widget.is_sensitive() && widget.is_mapped()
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
    /// Call this before `set_sensitive(false)`.
    pub fn capture(target: &impl IsA<gtk::Widget>) -> Self {
        let target = target.upcast_ref::<gtk::Widget>();
        Self::capture_any(&[target], target)
    }

    /// Give the focus to `target` later if any of `watched` has it now.
    pub fn capture_any(watched: &[&gtk::Widget], target: &impl IsA<gtk::Widget>) -> Self {
        Self {
            target: target.upcast_ref::<gtk::Widget>().downgrade(),
            had_focus: watched.iter().any(|w| has_focus_within(*w)),
        }
    }

    /// Give the focus back, unless it has gone to another widget meanwhile.
    pub fn restore(&self) -> bool {
        self.restore_or_fallback(&[])
    }

    /// Give it to the first of `fallbacks` that can have it if the widget that
    /// had it can't any more.
    pub fn restore_or_fallback(&self, fallbacks: &[&gtk::Widget]) -> bool {
        let target = self.target.upgrade();
        let mut widgets = target.iter().chain(fallbacks.iter().copied());
        let focus = widgets.find_map(|w| w.root()).and_then(|root| root.focus());
        let is_free = focus.is_none_or(|f| target.as_ref().is_some_and(|t| is_within(&f, t)));
        self.had_focus
            && is_free
            && (target.is_some_and(|t| focus_widget(&t)) || focus_first(fallbacks))
    }
}

fn is_within(widget: &gtk::Widget, parent: &gtk::Widget) -> bool {
    widget == parent || widget.is_ancestor(parent)
}

fn focus_first(widgets: &[&gtk::Widget]) -> bool {
    widgets.iter().any(|w| focus_fallback(w))
}

/// Whether `w` could have the focus, which nothing in a closed dialog can.
fn is_usable(w: &gtk::Widget) -> bool {
    w.root().is_some() && w.is_visible() && w.is_sensitive()
}

pub(super) fn focus_widget(w: &gtk::Widget) -> bool {
    is_usable(w) && w.grab_focus()
}

pub(super) fn focus_fallback(w: &gtk::Widget) -> bool {
    if !is_usable(w) {
        return false;
    }
    if let Some(list) = w.downcast_ref::<gtk::ListBox>() {
        return list_rows(list).any(|row| focus_row_default(&row));
    }
    if focus_widget(w) {
        return true;
    }
    w.child_focus(gtk::DirectionType::TabForward)
}

/// Takes over a number that is still being typed in the window of `widget`. GTK does that when
/// the focus moves on, which a keyboard shortcut doesn't cause.
pub fn finish_typing(widget: &impl IsA<gtk::Widget>) {
    let focus = widget.root().and_then(|root| root.focus());
    let number = focus.and_then(|focus| focus.ancestor(gtk::SpinButton::static_type()));
    if let Some(number) = number.and_downcast::<gtk::SpinButton>() {
        number.update();
    }
}

fn apply_state_with_fallback(
    target: &gtk::Widget,
    active: bool,
    fallbacks: &[&gtk::Widget],
    apply: impl FnOnce(bool),
) -> bool {
    let loses_focus = !active && has_focus_within(target);
    apply(active);
    loses_focus && focus_first(fallbacks)
}

/// Set `widget`'s visibility, moving focus to the first visible, sensitive fallback
/// when hiding a widget that currently contains keyboard focus.
pub fn set_visible_with_fallback(
    widget: &impl IsA<gtk::Widget>,
    visible: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    apply_state_with_fallback(target, visible, fallbacks, |v| target.set_visible(v))
}

/// Set `widget`'s sensitivity, moving focus to the first visible, sensitive fallback
/// when disabling a widget that currently contains keyboard focus.
pub fn set_sensitive_with_fallback(
    widget: &impl IsA<gtk::Widget>,
    sensitive: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    apply_state_with_fallback(target, sensitive, fallbacks, |s| target.set_sensitive(s))
}

/// Set an `adw::Banner`'s revealed state, moving focus to the first visible, sensitive
/// fallback when dismissing a banner that currently contains keyboard focus.
pub fn set_banner_revealed_with_fallback(
    banner: &adw::Banner,
    revealed: bool,
    fallbacks: &[&gtk::Widget],
) -> bool {
    apply_state_with_fallback(banner.upcast_ref(), revealed, fallbacks, |r| {
        banner.set_revealed(r);
    })
}

/// Shows `dialog` on top of `parent`, or in a window of its own.
///
/// libadwaita lets go of a dialog that was closed, and goes on using it: when animations are off
/// (GTK follows the setting of Windows), or when the dialog is at the bottom of a narrow window. If
/// nobody else keeps it, that may crash, so this does until libadwaita is done.
pub fn present_dialog(dialog: &impl IsA<adw::Dialog>, parent: Option<&gtk::Widget>) {
    let dialog = dialog.upcast_ref::<adw::Dialog>();
    let kept = RefCell::new(Some(dialog.clone()));
    dialog.connect_parent_notify(move |dialog| {
        if dialog.parent().is_none() {
            let kept = kept.take();
            glib::idle_add_local_once(move || drop(kept));
        }
    });
    dialog.present(parent);
}

/// Shows `dialog` and waits for its answer. When the caller has reacted to it,
/// the focus goes back to the widget in `parent` that had it before, or to one
/// of `fallbacks`, unless it is somewhere already.
pub fn answer(
    dialog: &adw::AlertDialog,
    parent: &adw::ApplicationWindow,
    fallbacks: &[&gtk::Widget],
) -> impl Future<Output = String> + use<> {
    let before = gtk::prelude::GtkWindowExt::focus(parent);
    let after: Vec<_> = before.iter().chain(fallbacks.iter().copied()).collect();
    let after: Vec<_> = after.iter().map(|w| w.downgrade()).collect();
    let (tx, rx) = async_channel::bounded(1);
    let answer = Rc::new(RefCell::new(None));
    dialog.connect_response(
        None,
        with!([answer], move |_, id| {
            answer.replace(Some(id.to_string()));
        }),
    );
    dialog.connect_closed(with!([parent = parent.downgrade()], move |dialog| {
        let close = dialog.close_response().to_string();
        glib::idle_add_local_once(with!([answer, tx, parent, after], move || {
            // libadwaita closes the dialog before it emits `response`. When
            // animations are off (GTK follows the Windows setting), `closed`
            // runs right away, so only now is the response sure to be known.
            let _ = tx.try_send(answer.take().unwrap_or(close));
            // The waiting task goes first.
            glib::idle_add_local_once(move || {
                let focus = parent
                    .upgrade()
                    .and_then(|p| gtk::prelude::GtkWindowExt::focus(&p));
                if !focus.is_some_and(|w| can_focus(&w)) {
                    let mut after = after.iter().filter_map(|w| w.upgrade());
                    after.any(|w| w.is_mapped() && focus_fallback(&w));
                }
            });
        }));
    }));
    present_dialog(dialog, Some(parent.upcast_ref()));
    async move { rx.recv().await.unwrap_or_default() }
}

/// Asks before something that can't be undone. `answers`: "no" and "yes".
pub fn ask(
    parent: &adw::ApplicationWindow,
    heading: &str,
    body: &str,
    answers: [&str; 2],
    fallbacks: &[&gtk::Widget],
) -> impl Future<Output = bool> + use<> {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("no", answers[0]), ("yes", answers[1])]);
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("no"));
    dialog.set_close_response("no");
    let answer = answer(&dialog, parent, fallbacks);
    async move { answer.await == "yes" }
}

/// Shows `dialog` with the focus on `initial`. When it closes, the focus goes
/// back to the widget in `parent` that had it before.
pub fn present_dialog_with_focus(
    dialog: &adw::Dialog,
    parent: &impl IsA<gtk::Widget>,
    initial: Option<&impl IsA<gtk::Widget>>,
) {
    let parent = parent.upcast_ref::<gtk::Widget>();
    let before = parent.root().and_then(|r| r.focus());
    if let Some(before) = before.map(|w| w.downgrade()) {
        dialog.connect_closed(move |_| {
            glib::idle_add_local_once(with!([before], move || {
                if let Some(before) = before.upgrade().filter(can_focus)
                    && before
                        .root()
                        .and_then(|r| r.focus())
                        .is_none_or(|f| is_within(&f, &before))
                {
                    before.grab_focus();
                }
            }));
        });
    }
    dialog.set_focus(initial);
    present_dialog(dialog, Some(parent));
    if let Some(initial) = initial.map(|w| w.upcast_ref::<gtk::Widget>()) {
        initial.grab_focus();
        let initial = initial.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(initial) = initial.upgrade().filter(can_focus)
                && !has_focus_within(&initial)
            {
                initial.grab_focus();
            }
        });
    }
}

/// Closes `dialog` after waiting for something. Whoever opened it may have been faster. Returns
/// whether it was still open.
pub fn close_if_open(dialog: &impl IsA<adw::Dialog>) -> bool {
    let dialog = dialog.upcast_ref::<adw::Dialog>();
    dialog.parent().is_some() && dialog.close()
}

#[cfg(test)]
mod tests;
