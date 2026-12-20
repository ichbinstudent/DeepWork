//! Small widget helpers.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::lists::{FilterList, TargetOs};
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_clock, format_time};
use gtk::gdk;

/// Convert a [`ClientError`] into plain-language copy suitable for desktop GUI
/// surfaces (toasts, tray notifications, inline form errors).
///
/// Human-written daemon refusals (`ClientError::Refused`) are preserved as-is,
/// while transport/OS and protocol errors are translated into actionable
/// messages free of raw `std::io::Error` or `serde_json` details.
pub fn format_client_error(err: &ClientError) -> String {
    match err {
        ClientError::Refused { message, .. } => {
            if message.trim().is_empty() {
                "The DeepWork service couldn't complete that request.".to_string()
            } else {
                message.clone()
            }
        }
        ClientError::ServiceNotRunning => {
            "Couldn't reach the DeepWork service. Check that it's running and try again."
                .to_string()
        }
        ClientError::PermissionDenied => {
            "You don't have permission to connect to the DeepWork service.".to_string()
        }
        ClientError::SpoofedService => {
            "Another program is posing as the DeepWork service. Restart your computer, and if \
             that doesn't help, ask an administrator to look for it."
                .to_string()
        }
        ClientError::Unavailable(detail) => {
            let lower = detail.to_ascii_lowercase();
            if lower.contains("posing as") {
                "Another program is posing as the DeepWork service. Restart your computer, and if \
                 that doesn't help, ask an administrator to look for it."
                    .to_string()
            } else if lower.contains("aren't allowed")
                || lower.contains("not allowed")
                || lower.contains("permission")
            {
                "You don't have permission to connect to the DeepWork service.".to_string()
            } else {
                "Couldn't reach the DeepWork service. Check that it's running and try again."
                    .to_string()
            }
        }
        ClientError::Protocol(_) => {
            "Received an unexpected reply from the DeepWork service. Try restarting the app or \
             service."
                .to_string()
        }
    }
}

/// Log raw transport/protocol failure details to stderr for troubleshooting and
/// return the plain-language GUI message from [`format_client_error`].
pub fn log_and_format_client_error(err: &ClientError) -> String {
    if !matches!(err, ClientError::Refused { .. }) {
        eprintln!("deepwork: {err}");
    }
    format_client_error(err)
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

    /// Show `message`, mark the bound target invalid, link `ErrorMessage`, and announce it.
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
            announcer.announce(message, gtk::AccessibleAnnouncementPriority::High);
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
    #[allow(dead_code)]
    pub fn is_showing(&self, message: &str) -> bool {
        self.container.is_visible() && self.label.label() == message
    }

    /// Show `message` persistently and announce it politely to assistive technologies.
    pub fn set(&self, message: &str) {
        self.label.set_label(message);
        self.container.set_visible(true);
        self.container
            .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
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

pub fn color_rgba_for_theme(name: &str, dark: bool) -> gdk::RGBA {
    let hex = crate::theme::block_color_hex(name, dark);
    gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLUE)
}

pub fn color_rgba(name: &str) -> gdk::RGBA {
    color_rgba_for_theme(name, adw::StyleManager::default().is_dark())
}

pub fn dot(color: &str) -> gtk::Box {
    let d = gtk::Box::builder()
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    d.add_css_class("dot");
    d.add_css_class(color);
    d
}

pub fn pill(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .build();
    l.add_css_class("pill-label");
    if !class.is_empty() {
        l.add_css_class(class);
    }
    l
}

/// Compact duration for tiles and the ring: "0m", "45m", "2h 05m".
pub fn short_duration(secs: f64) -> String {
    if secs < 60.0 {
        return "0m".into();
    }
    deepwork_core::format_duration(secs)
        .replace(" min", "m")
        .replace(" h ", "h ")
        .replace(" d ", "d ")
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

const ROW_KEY_PREFIX: &str = "dw-key:";
const CONTROL_NAME_PREFIX: &str = "dw-ctrl:";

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

/// Tag a `gtk::ListBoxRow` with a stable key used to restore focus across rebuilds.
pub fn set_row_key(row: &impl IsA<gtk::ListBoxRow>, key: &str) {
    row.upcast_ref::<gtk::ListBoxRow>()
        .set_widget_name(&format!("{ROW_KEY_PREFIX}{key}"));
}

/// Tag an interactive descendant inside a `gtk::ListBoxRow` with a stable control name.
pub fn set_control_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    widget.set_widget_name(&format!("{CONTROL_NAME_PREFIX}{name}"));
}

pub fn row_key(row: &gtk::ListBoxRow) -> Option<String> {
    row.widget_name()
        .as_str()
        .strip_prefix(ROW_KEY_PREFIX)
        .map(str::to_string)
}

fn direct_row(list: &gtk::ListBox, widget: &gtk::Widget) -> Option<gtk::ListBoxRow> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let mut cur = widget.clone();
    loop {
        let parent = cur.parent()?;
        if parent == *list_widget {
            return cur.downcast::<gtk::ListBoxRow>().ok();
        }
        cur = parent;
    }
}

fn saved_control_name(row: &gtk::ListBoxRow, focused: &gtk::Widget) -> Option<String> {
    let row_widget = row.upcast_ref::<gtk::Widget>();
    let mut cur = focused.clone();
    while cur != *row_widget {
        if let Some(name) = cur.widget_name().as_str().strip_prefix(CONTROL_NAME_PREFIX) {
            return Some(name.to_string());
        }
        cur = cur.parent()?;
    }
    None
}

fn find_control(root: &gtk::Widget, ctrl_widget_name: &str) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(c) = child {
        if c.widget_name().as_str() == ctrl_widget_name {
            return Some(c);
        }
        if let Some(found) = find_control(&c, ctrl_widget_name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn focus_widget(w: &gtk::Widget) -> bool {
    w.is_visible() && w.is_sensitive() && w.grab_focus()
}

fn focus_fallback(w: &gtk::Widget) -> bool {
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

fn focus_control(row: &gtk::ListBoxRow, control_name: &str) -> bool {
    let target_name = format!("{CONTROL_NAME_PREFIX}{control_name}");
    find_control(row.upcast_ref(), &target_name).is_some_and(|w| focus_widget(&w))
}

fn focus_row_default(row: &gtk::ListBoxRow) -> bool {
    if !row.is_visible() || !row.is_sensitive() {
        return false;
    }
    if row.grab_focus() {
        return true;
    }
    row.child_focus(gtk::DirectionType::TabForward)
}

struct SavedListFocus {
    row_key: Option<String>,
    row_index: i32,
    control_name: Option<String>,
}

fn capture_list_focus(list: &gtk::ListBox) -> Option<SavedListFocus> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let focused = list_widget.root().and_then(|r| r.focus())?;
    if focused == *list_widget {
        return Some(SavedListFocus {
            row_key: None,
            row_index: 0,
            control_name: None,
        });
    }
    let row = direct_row(list, &focused)?;
    Some(SavedListFocus {
        row_key: row_key(&row),
        row_index: row.index(),
        control_name: saved_control_name(&row, &focused),
    })
}

fn restore_list_focus(list: &gtk::ListBox, saved: SavedListFocus, fallbacks: &[&gtk::Widget]) {
    let mut rows = Vec::new();
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        rows.push(row);
        i += 1;
    }

    if list.is_visible() && !rows.is_empty() {
        if let Some(key) = &saved.row_key
            && let Some(row) = rows
                .iter()
                .find(|r| row_key(r).as_deref() == Some(key.as_str()))
        {
            if let Some(ctrl) = &saved.control_name
                && focus_control(row, ctrl)
            {
                return;
            }
            if focus_row_default(row) {
                return;
            }
        }

        let n = rows.len();
        let start = saved.row_index.max(0).min((n - 1) as i32) as usize;
        let mut order = Vec::with_capacity(n);
        order.push(start);
        for d in 1..n {
            if start + d < n {
                order.push(start + d);
            }
            if start >= d {
                order.push(start - d);
            }
        }

        if let Some(ctrl) = &saved.control_name {
            for &idx in &order {
                if focus_control(&rows[idx], ctrl) {
                    return;
                }
            }
        }
        for &idx in &order {
            if focus_row_default(&rows[idx]) {
                return;
            }
        }
    }

    for fb in fallbacks {
        if focus_fallback(fb) {
            return;
        }
    }
}

/// Focus a row in `list` matching `key`, falling back to the nearest surviving row
/// around `row_index`, then the first visible, sensitive widget in `fallbacks`.
pub fn focus_listbox(
    list: &gtk::ListBox,
    key: Option<&str>,
    row_index: i32,
    fallbacks: &[&gtk::Widget],
) {
    restore_list_focus(
        list,
        SavedListFocus {
            row_key: key.map(str::to_string),
            row_index,
            control_name: None,
        },
        fallbacks,
    );
}

/// Rebuild a `gtk::ListBox` while preserving keyboard focus when it lies inside the list.
///
/// Before clearing rows, captures the focused row's stable key (or index) and any named
/// descendant control. After `build` appends new rows and updates visibility, restores focus
/// to the matching row/control, the closest surviving row, or the first focusable fallback.
pub fn rebuild_listbox(
    list: &gtk::ListBox,
    fallbacks: &[&gtk::Widget],
    build: impl FnOnce(&gtk::ListBox),
) {
    let saved = capture_list_focus(list);
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    build(list);
    if let Some(saved) = saved {
        restore_list_focus(list, saved, fallbacks);
    }
}

/// "22 websites · 2 apps" for a filter list on `os`, counting distinct
/// OS-relevant applications.
pub fn list_summary_for(l: &FilterList, os: TargetOs) -> String {
    let mut parts = vec![];
    if !l.websites.is_empty() {
        parts.push(plural(l.websites.len(), "website", "websites"));
    }
    let app_count = l
        .apps_for(os)
        .map(|a| a.label.unwrap_or(a.rule))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if app_count > 0 {
        parts.push(plural(app_count, "app", "apps"));
    }
    parts.join(" · ")
}

/// "22 websites · 2 apps" for a filter list on the current OS.
pub fn list_summary(l: &FilterList) -> String {
    list_summary_for(l, TargetOs::current())
}

/// "all apps but 2" for a block that allows only some apps.
pub fn all_websites_but(allowed: usize) -> String {
    match allowed {
        0 => "all websites".into(),
        n => format!("all websites but {n}"),
    }
}

pub fn all_apps_but(allowed: usize) -> String {
    match allowed {
        0 => "all apps".into(),
        n => format!("all apps but {n}"),
    }
}

/// "2 lists · 46 websites · 22 apps · Weekdays 09:00–17:00 · Lock: Strict"
pub fn block_summary(cfg: &BlockConfig) -> String {
    let mut parts = vec![];
    if !cfg.lists.is_empty() {
        parts.push(plural(cfg.lists.len(), "list", "lists"));
    }
    let (sites, apps) = (cfg.effective_websites().len(), cfg.effective_apps().len());
    match cfg.allowed_websites() {
        Some(allowed) => parts.push(all_websites_but(allowed.len())),
        None if sites > 0 => parts.push(plural(sites, "website", "websites")),
        None => {}
    }
    match cfg.allowed_apps() {
        Some(allowed) => parts.push(all_apps_but(allowed.len())),
        None if apps > 0 => parts.push(plural(apps, "app", "apps")),
        None => {}
    }
    if parts.is_empty() {
        parts.push("Empty".into());
    }
    if cfg.schedule_enabled && !cfg.schedule.is_empty() {
        parts.push(describe_schedule(&cfg.schedule));
    }
    if cfg.lock != LockKind::None {
        parts.push(format!("Lock: {}", cfg.lock.label()));
    }
    parts.join(" · ")
}

/// Decorative lock indicator paired with visible lock text in the row subtitle.
pub fn decorative_lock_icon(lock: LockKind) -> gtk::Image {
    let img = gtk::Image::builder()
        .icon_name("changes-prevent-symbolic")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .tooltip_text(format!("Lock: {}", lock.label()))
        .build();
    img.add_css_class("dimmed");
    img
}

/// One-line live state for an active block.
pub fn live_line(b: &BlockStatus, now: f64) -> String {
    if b.paused {
        return format!("On a break · back in {}", format_clock(b.pause_until - now));
    }
    if let Some((true, left)) = b.pomodoro {
        return format!("Pomodoro break · back in {}", format_clock(left));
    }
    let mut s = match b.window_end {
        Some(end) => format!(
            "{} left · until {}",
            format_clock(end - now),
            format_time(end)
        ),
        None => "Off".into(),
    };
    if let Some((false, left)) = b.pomodoro {
        s.push_str(&format!(" · break in {}", format_clock(left)));
    }
    if b.undo_grace_until > now {
        s.push_str(&format!(
            " · undo for {}",
            format_clock(b.undo_grace_until - now)
        ));
    } else if b.cooldown_claim_until > now {
        s.push_str(&format!(
            " · confirm unlock within {}",
            format_clock(b.cooldown_claim_until - now)
        ));
    } else if b.cooldown_unlock_at > now {
        s.push_str(&format!(
            " · cooldown {}",
            format_clock(b.cooldown_unlock_at - now)
        ));
    }
    s
}

/// Badge for a block: (text, css class).
pub fn badge(b: &BlockStatus) -> (&'static str, &'static str) {
    if b.on_break {
        ("Break", "break")
    } else if b.active
        && b.session_locked
        && b.config.lock == deepwork_core::model::LockKind::Hardcore
    {
        ("Hardcore", "locked")
    } else if b.active && b.session_locked {
        ("Locked", "locked")
    } else if b.active {
        ("Active", "active")
    } else if b.protected && b.settings_locked {
        ("Protected", "locked")
    } else if b.config.schedule_enabled && !b.config.schedule.is_empty() {
        ("Scheduled", "")
    } else {
        ("Off", "")
    }
}

pub fn set_accessible_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(name)]);
}

#[allow(dead_code)]
pub fn set_accessible_description(widget: &impl IsA<gtk::Widget>, description: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Description(description)]);
}

pub fn set_labelled_by(widget: &impl IsA<gtk::Widget>, labels: &[&impl IsA<gtk::Widget>]) {
    let refs: Vec<&gtk::Accessible> = labels
        .iter()
        .map(|w| w.upcast_ref::<gtk::Widget>().upcast_ref())
        .collect();
    widget
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&refs)]);
}

pub fn set_described_by(widget: &impl IsA<gtk::Widget>, descriptions: &[&impl IsA<gtk::Widget>]) {
    let refs: Vec<&gtk::Accessible> = descriptions
        .iter()
        .map(|w| w.upcast_ref::<gtk::Widget>().upcast_ref())
        .collect();
    widget
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::DescribedBy(&refs)]);
}

pub fn decorative_icon(icon_name: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon_name)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

pub fn decorative_image() -> gtk::Image {
    gtk::Image::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

pub fn decorative_gicon(
    icon: Option<&gtk::gio::Icon>,
    fallback_icon_name: &str,
    pixel_size: i32,
) -> gtk::Image {
    let img = match icon {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name(fallback_icon_name),
    };
    img.set_pixel_size(pixel_size);
    img.set_accessible_role(gtk::AccessibleRole::Presentation);
    img
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    icon_button_labeled(icon, tooltip, tooltip)
}

pub fn icon_button_labeled(icon: &str, tooltip: &str, accessible_name: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("flat");
    set_accessible_name(&b, accessible_name);
    b
}

pub fn text_button(label: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build();
    for c in classes {
        b.add_css_class(c);
    }
    b
}

pub fn text_button_labeled(label: &str, classes: &[&str], accessible_name: &str) -> gtk::Button {
    let b = text_button(label, classes);
    set_accessible_name(&b, accessible_name);
    b
}

/// Mutually-exclusive duration preset toggles that wrap cleanly on narrow widths.
#[derive(Clone)]
pub struct WrapToggleGroup {
    pub widget: adw::WrapBox,
    buttons: Vec<(u32, gtk::ToggleButton)>,
    syncing: std::rc::Rc<std::cell::Cell<bool>>,
}

impl WrapToggleGroup {
    pub fn new(choices: &[(u32, &str)]) -> Self {
        let widget = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .align(0.5)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        let mut buttons = Vec::with_capacity(choices.len());
        let mut first: Option<gtk::ToggleButton> = None;
        for &(val, label) in choices {
            let b = gtk::ToggleButton::builder().label(label).build();
            b.add_css_class("pill");
            if let Some(f) = &first {
                b.set_group(Some(f));
            } else {
                first = Some(b.clone());
            }
            widget.append(&b);
            buttons.push((val, b));
        }
        Self {
            widget,
            buttons,
            syncing: std::rc::Rc::new(std::cell::Cell::new(false)),
        }
    }

    pub fn set_active(&self, value: Option<u32>) {
        self.syncing.set(true);
        let mut matched = false;
        for (val, b) in &self.buttons {
            if value == Some(*val) {
                b.set_active(true);
                matched = true;
            }
        }
        if !matched {
            for (_, b) in &self.buttons {
                if b.is_active() {
                    b.set_active(false);
                }
            }
        }
        self.syncing.set(false);
    }

    pub fn connect_changed(&self, f: impl Fn(u32) + 'static) {
        let f = std::rc::Rc::new(f);
        for (val, b) in &self.buttons {
            let (val, f, syncing) = (*val, f.clone(), self.syncing.clone());
            b.connect_toggled(move |btn| {
                if !syncing.get() && btn.is_active() {
                    f(val);
                }
            });
        }
    }
}

/// Signature used to decide whether a list needs rebuilding.
pub fn signature<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Groups of the current user that give root-equivalent access (e.g.
/// `docker`), which hardcore mode can't take away.
pub fn root_equivalent_groups() -> Vec<String> {
    const RISKY: &[&str] = &["docker", "lxd", "incus-admin", "disk"];
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let Some(uid) = read("/proc/self/status").lines().find_map(|l| {
        l.strip_prefix("Uid:")
            .and_then(|v| v.split_whitespace().next().map(str::to_string))
    }) else {
        return vec![];
    };
    let passwd = read("/etc/passwd");
    let Some((name, gid)) = passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 3 && f[2] == uid).then(|| (f[0].to_string(), f[3].to_string()))
    }) else {
        return vec![];
    };
    read("/etc/group")
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() < 4 || !RISKY.contains(&f[0]) {
                return None;
            }
            let member = f[2] == gid || f[3].split(',').any(|m| m == name);
            member.then(|| f[0].to_string())
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;
