//! "Keyboard shortcuts" section in Settings for configuring the native OS global hotkey.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::Status;
use gtk::{gdk, glib};

use crate::platform::hotkey_model::{
    HotkeyBackendKind, HotkeyStatus, hotkey_from_gdk, parse_accelerator,
};
use crate::prefs::{
    self, DEFAULT_GLOBAL_SHORTCUT_ACCEL, GlobalShortcutPrefs, MAX_DURATION_MINUTES,
    MIN_DURATION_MINUTES,
};
use crate::window::Ctx;

/// Ordered block options for the target block ComboRow.
/// Index 0 is always `None` ("Last used block").
#[derive(Debug, PartialEq, Eq)]
struct TargetBlockOption {
    id: Option<String>,
    label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BindingRowView {
    visible: bool,
    title: &'static str,
    subtitle: &'static str,
    badge_label: String,
    button_label: &'static str,
    button_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusRowView {
    title: &'static str,
    subtitle: String,
    icon_name: &'static str,
    is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShortcutsStatusView {
    enable_sensitive: bool,
    binding: BindingRowView,
    status_row: Option<StatusRowView>,
}

fn build_status_view(status: &HotkeyStatus, prefs: &GlobalShortcutPrefs) -> ShortcutsStatusView {
    let binding = match status.backend {
        HotkeyBackendKind::Portal => {
            let (badge_label, subtitle) = match status.trigger_description.as_deref() {
                Some(trigger) => (trigger.to_string(), "Managed by your desktop environment"),
                None => (
                    "Not assigned".to_string(),
                    "Assign a key combination in your desktop's shortcut dialog",
                ),
            };
            BindingRowView {
                visible: status.available,
                title: "System shortcut",
                subtitle,
                badge_label,
                button_label: "Configure…",
                button_sensitive: status.available && prefs.enabled,
            }
        }
        HotkeyBackendKind::InAppRecorder => {
            let badge_label = status
                .trigger_description
                .clone()
                .unwrap_or_else(|| display_accelerator(&prefs.accelerator));
            BindingRowView {
                visible: status.available,
                title: "Shortcut keys",
                subtitle: "Press Record and choose a modifier + key combo",
                badge_label,
                button_label: "Record…",
                button_sensitive: status.available && prefs.enabled,
            }
        }
        HotkeyBackendKind::Unsupported => BindingRowView {
            visible: false,
            title: "System shortcut",
            subtitle: "",
            badge_label: String::new(),
            button_label: "Configure…",
            button_sensitive: false,
        },
    };

    let status_row = if !status.available {
        Some(StatusRowView {
            title: "Global shortcuts unavailable",
            subtitle: status
                .detail
                .clone()
                .unwrap_or_else(|| "Not supported in this session.".to_string()),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    } else if status.is_error {
        Some(StatusRowView {
            title: "Shortcut registration failed",
            subtitle: status
                .detail
                .clone()
                .unwrap_or_else(|| "Could not register the global shortcut.".to_string()),
            icon_name: "dialog-warning-symbolic",
            is_error: true,
        })
    } else {
        status.detail.as_deref().map(|detail| StatusRowView {
            title: "Shortcut status",
            subtitle: detail.to_string(),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    };

    ShortcutsStatusView {
        enable_sensitive: status.available,
        binding,
        status_row,
    }
}

fn build_target_options(
    status: Option<&Status>,
    configured_id: Option<&str>,
) -> (Vec<TargetBlockOption>, u32) {
    let mut options = vec![TargetBlockOption {
        id: None,
        label: "Last used block".to_string(),
    }];
    let mut selected = 0u32;

    if let Some(status) = status {
        for block in &status.blocks {
            let idx = options.len() as u32;
            if configured_id == Some(block.id.as_str()) {
                selected = idx;
            }
            options.push(TargetBlockOption {
                id: Some(block.id.clone()),
                label: block.config.name.clone(),
            });
        }
    }

    if let Some(id) = configured_id
        && selected == 0
    {
        selected = options.len() as u32;
        options.push(TargetBlockOption {
            id: Some(id.to_string()),
            label: "Missing block (deleted)".to_string(),
        });
    }

    (options, selected)
}

fn display_accelerator(accel: &str) -> String {
    parse_accelerator(accel)
        .map(|p| p.to_display_label())
        .unwrap_or_else(|_| accel.to_string())
}

fn update_shortcut_prefs(
    ctx: &Ctx,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    mutate: impl FnOnce(&mut GlobalShortcutPrefs) -> bool,
) -> bool {
    let next = {
        let mut guard = state.borrow_mut();
        if !mutate(&mut guard) {
            return false;
        }
        guard.clone()
    };
    ctx.hotkeys.update_prefs(next);
    true
}

struct StatusWidgets {
    enable_row: adw::SwitchRow,
    binding_row: adw::ActionRow,
    shortcut_badge: gtk::Label,
    bind_btn: gtk::Button,
    status_row: adw::ActionRow,
    status_icon: gtk::Image,
}

impl StatusWidgets {
    fn new(initial_enabled: bool) -> Rc<Self> {
        let enable_row = adw::SwitchRow::builder()
            .title("Global quick-start shortcut")
            .subtitle("Listen for a system-wide shortcut to start a focus block")
            .active(initial_enabled)
            .build();

        let binding_row = adw::ActionRow::builder().build();
        let shortcut_badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["muted-text"])
            .build();
        let bind_btn = gtk::Button::builder().valign(gtk::Align::Center).build();
        binding_row.add_suffix(&shortcut_badge);
        binding_row.add_suffix(&bind_btn);

        let status_row = adw::ActionRow::builder()
            .title("Shortcut status")
            .visible(false)
            .build();
        let status_icon = gtk::Image::builder().valign(gtk::Align::Center).build();
        status_row.add_prefix(&status_icon);

        Rc::new(Self {
            enable_row,
            binding_row,
            shortcut_badge,
            bind_btn,
            status_row,
            status_icon,
        })
    }

    fn apply(&self, status: &HotkeyStatus, state: &RefCell<GlobalShortcutPrefs>) {
        // Drop the RefCell borrow before updating GTK widgets.
        let view = build_status_view(status, &state.borrow());
        self.apply_view(&view);
    }

    fn apply_view(&self, view: &ShortcutsStatusView) {
        self.enable_row.set_sensitive(view.enable_sensitive);

        self.binding_row.set_visible(view.binding.visible);
        self.binding_row.set_title(view.binding.title);
        self.binding_row.set_subtitle(view.binding.subtitle);
        self.shortcut_badge.set_label(&view.binding.badge_label);
        self.bind_btn.set_label(view.binding.button_label);
        self.bind_btn.set_sensitive(view.binding.button_sensitive);

        match &view.status_row {
            Some(row) => {
                self.status_row.set_visible(true);
                self.status_row.set_title(row.title);
                self.status_row.set_subtitle(&row.subtitle);
                self.status_icon.set_icon_name(Some(row.icon_name));
                if row.is_error {
                    self.status_icon.add_css_class("error");
                } else {
                    self.status_icon.remove_css_class("error");
                }
            }
            None => {
                self.status_row.set_visible(false);
            }
        }
    }
}

fn build_duration_row(initial_minutes: u32) -> adw::SpinRow {
    let duration_row = adw::SpinRow::with_range(
        MIN_DURATION_MINUTES as f64,
        MAX_DURATION_MINUTES as f64,
        5.0,
    );
    duration_row.set_title("Session duration (minutes)");
    duration_row.set_subtitle("Length of the focus block started by the global shortcut");
    duration_row.set_value(initial_minutes as f64);
    duration_row
}

fn build_overlay_row(window: &adw::ApplicationWindow) -> adw::ActionRow {
    let overlay_row = adw::ActionRow::builder()
        .title("View all keyboard shortcuts")
        .subtitle("Open the shortcuts reference (Ctrl+?)")
        .activatable(true)
        .build();
    overlay_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let window = window.clone();
    overlay_row.connect_activated(move |_| {
        if let Some(app) = window.application() {
            app.activate_action("shortcuts", None);
        }
    });
    overlay_row
}

fn wire_status_handlers(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    status_widgets: &Rc<StatusWidgets>,
) {
    {
        let status_widgets = status_widgets.clone();
        let state = state.clone();
        ctx.hotkeys
            .subscribe(move |status| status_widgets.apply(status, &state));
    }

    {
        let state = state.clone();
        let ctx = ctx.clone();
        let widgets = status_widgets.clone();
        status_widgets.enable_row.connect_active_notify(move |row| {
            let active = row.is_active();
            update_shortcut_prefs(&ctx, &state, |prefs| {
                prefs.enabled = active;
                true
            });
            widgets.apply(&ctx.hotkeys.status(), &state);
        });
    }

    {
        let state = state.clone();
        let ctx = ctx.clone();
        let widgets = status_widgets.clone();
        status_widgets
            .bind_btn
            .connect_clicked(move |_| match ctx.hotkeys.status().backend {
                HotkeyBackendKind::Portal => {
                    ctx.hotkeys.configure(Some(ctx.window.upcast_ref()));
                }
                HotkeyBackendKind::InAppRecorder => {
                    open_recorder_dialog(&ctx, &state, &widgets);
                }
                HotkeyBackendKind::Unsupported => {}
            });
    }
}

fn wire_block_row_handler(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    syncing: &Rc<Cell<bool>>,
    block_options: &Rc<RefCell<Vec<TargetBlockOption>>>,
    block_row: &adw::ComboRow,
) {
    let state = state.clone();
    let syncing = syncing.clone();
    let block_options = block_options.clone();
    let ctx = ctx.clone();
    block_row.connect_selected_notify(move |row| {
        if syncing.get() {
            return;
        }
        let idx = row.selected() as usize;
        let selected_id = block_options
            .borrow()
            .get(idx)
            .and_then(|opt| opt.id.clone());
        update_shortcut_prefs(&ctx, &state, |prefs| {
            if prefs.block_id == selected_id {
                return false;
            }
            prefs.block_id = selected_id;
            true
        });
    });
}

fn wire_duration_row_handler(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    duration_row: &adw::SpinRow,
) {
    let state = state.clone();
    let ctx = ctx.clone();
    duration_row.connect_value_notify(move |row| {
        let minutes = (row.value() as u32).clamp(MIN_DURATION_MINUTES, MAX_DURATION_MINUTES);
        update_shortcut_prefs(&ctx, &state, |prefs| {
            if prefs.duration_minutes == Some(minutes) {
                return false;
            }
            prefs.duration_minutes = Some(minutes);
            true
        });
    });
}

pub(super) struct ShortcutsSection {
    group: adw::PreferencesGroup,
    state: Rc<RefCell<GlobalShortcutPrefs>>,
    syncing: Rc<Cell<bool>>,
    block_options: Rc<RefCell<Vec<TargetBlockOption>>>,
    block_row: adw::ComboRow,
}

impl ShortcutsSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let initial_prefs = prefs::load_global_shortcut();
        let last_duration = prefs::load().last_duration_minutes;
        let initial_status = ctx.hotkeys.status();

        let group = adw::PreferencesGroup::builder()
            .title("Keyboard shortcuts")
            .description(
                "Start a focus block from any application, even while DeepWork is hidden in the \
                 tray. Locked blocks still ask for confirmation.",
            )
            .build();

        let state = Rc::new(RefCell::new(initial_prefs.clone()));
        let syncing = Rc::new(Cell::new(false));
        let block_options: Rc<RefCell<Vec<TargetBlockOption>>> = Rc::new(RefCell::new(Vec::new()));

        let status_widgets = StatusWidgets::new(initial_prefs.enabled);
        let block_row = adw::ComboRow::builder()
            .title("Target block")
            .subtitle("Which focus block the global shortcut starts")
            .build();
        let duration_row =
            build_duration_row(initial_prefs.effective_duration_minutes(last_duration));
        let overlay_row = build_overlay_row(&ctx.window);

        group.add(&status_widgets.enable_row);
        group.add(&status_widgets.binding_row);
        group.add(&block_row);
        group.add(&duration_row);
        group.add(&status_widgets.status_row);
        group.add(&overlay_row);

        status_widgets.apply(&initial_status, &state);
        wire_status_handlers(ctx, &state, &status_widgets);
        wire_block_row_handler(ctx, &state, &syncing, &block_options, &block_row);
        wire_duration_row_handler(ctx, &state, &duration_row);

        let section = Self {
            group,
            state,
            syncing,
            block_options,
            block_row,
        };
        section.update(ctx.store.status().as_deref());
        section
    }

    pub(super) fn update(&self, status: Option<&Status>) {
        let configured_id = self.state.borrow().block_id.clone();
        let (options, selected) = build_target_options(status, configured_id.as_deref());
        let model = {
            let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            gtk::StringList::new(&labels)
        };

        self.syncing.set(true);
        *self.block_options.borrow_mut() = options;
        self.block_row.set_model(Some(&model));
        self.block_row.set_selected(selected);
        self.syncing.set(false);
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }
}

struct RecorderDialogWidgets {
    dialog: adw::Dialog,
    feedback: gtk::Label,
    reset_btn: gtk::Button,
    cancel_btn: gtk::Button,
}

fn build_recorder_dialog(current_accel: &str) -> RecorderDialogWidgets {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();

    let prompt = gtk::Label::builder()
        .label("Press your new shortcut combination now.\nInclude Ctrl, Alt, or Win with a key. Press Escape to cancel.")
        .justify(gtk::Justification::Center)
        .wrap(true)
        .build();
    content.append(&prompt);

    let current = display_accelerator(current_accel);
    let preview = gtk::Label::builder()
        .label(format!("Current: {current}"))
        .css_classes(["title-3"])
        .build();
    content.append(&preview);

    let feedback = gtk::Label::builder()
        .wrap(true)
        .justify(gtk::Justification::Center)
        .visible(false)
        .css_classes(["error"])
        .build();
    content.append(&feedback);

    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    let reset_btn = gtk::Button::with_label("Reset to Default");
    let cancel_btn = gtk::Button::with_label("Cancel");
    actions.append(&reset_btn);
    actions.append(&cancel_btn);
    content.append(&actions);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title("Record Global Shortcut")
        .content_width(380)
        .child(&tv)
        .build();

    RecorderDialogWidgets {
        dialog,
        feedback,
        reset_btn,
        cancel_btn,
    }
}

fn wire_recorder_key_controller(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    status_widgets: &Rc<StatusWidgets>,
    dialog: &adw::Dialog,
    feedback: &gtk::Label,
) {
    let key_ctrl = gtk::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);

    let dialog_clone = dialog.clone();
    let state = state.clone();
    let ctx = ctx.clone();
    let status_widgets = status_widgets.clone();
    let feedback = feedback.clone();
    key_ctrl.connect_key_pressed(move |_, key, _, mods| {
        if key == gdk::Key::Escape && mods.is_empty() {
            dialog_clone.close();
            return glib::Propagation::Stop;
        }
        match hotkey_from_gdk(key, mods) {
            Ok(parsed) => {
                let accel = parsed.to_gtk_accel();
                update_shortcut_prefs(&ctx, &state, |prefs| {
                    prefs.accelerator = accel;
                    true
                });
                let status = ctx.hotkeys.status();
                status_widgets.apply(&status, &state);
                if status.is_error {
                    feedback.set_label(
                        status
                            .detail
                            .as_deref()
                            .unwrap_or("Could not register shortcut."),
                    );
                    feedback.set_visible(true);
                } else {
                    ctx.toast(&format!(
                        "Global shortcut set to {}",
                        parsed.to_display_label()
                    ));
                    dialog_clone.close();
                }
                glib::Propagation::Stop
            }
            Err(err) => {
                feedback.set_label(&err.to_string());
                feedback.set_visible(true);
                glib::Propagation::Stop
            }
        }
    });
    dialog.add_controller(key_ctrl);
}

fn open_recorder_dialog(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    status_widgets: &Rc<StatusWidgets>,
) {
    let widgets = build_recorder_dialog(&state.borrow().accelerator);

    {
        let dialog = widgets.dialog.clone();
        widgets.cancel_btn.connect_clicked(move |_| {
            dialog.close();
        });
    }

    {
        let dialog = widgets.dialog.clone();
        let state = state.clone();
        let ctx = ctx.clone();
        let status_widgets = status_widgets.clone();
        widgets.reset_btn.connect_clicked(move |_| {
            update_shortcut_prefs(&ctx, &state, |prefs| {
                prefs.accelerator = DEFAULT_GLOBAL_SHORTCUT_ACCEL.to_string();
                true
            });
            status_widgets.apply(&ctx.hotkeys.status(), &state);
            dialog.close();
        });
    }

    wire_recorder_key_controller(
        ctx,
        state,
        status_widgets,
        &widgets.dialog,
        &widgets.feedback,
    );
    widgets.dialog.present(Some(&ctx.window));
}

#[cfg(test)]
mod tests;
