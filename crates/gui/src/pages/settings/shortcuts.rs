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
struct TargetBlockOption {
    id: Option<String>,
    label: String,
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

        let enable_row = adw::SwitchRow::builder()
            .title("Global quick-start shortcut")
            .subtitle("Listen for a system-wide shortcut to start a focus block")
            .active(initial_prefs.enabled)
            .build();
        group.add(&enable_row);

        let binding_row = adw::ActionRow::builder()
            .title(match initial_status.backend {
                HotkeyBackendKind::Portal => "System shortcut",
                HotkeyBackendKind::InAppRecorder => "Shortcut keys",
                HotkeyBackendKind::Unsupported => "System shortcut",
            })
            .build();
        let shortcut_badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["muted-text"])
            .build();
        let bind_btn = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .label(match initial_status.backend {
                HotkeyBackendKind::Portal => "Configure…",
                HotkeyBackendKind::InAppRecorder => "Record…",
                HotkeyBackendKind::Unsupported => "Configure…",
            })
            .build();
        binding_row.add_suffix(&shortcut_badge);
        binding_row.add_suffix(&bind_btn);
        group.add(&binding_row);

        let block_row = adw::ComboRow::builder()
            .title("Target block")
            .subtitle("Which focus block the global shortcut starts")
            .build();
        group.add(&block_row);

        let duration_row = adw::SpinRow::with_range(
            MIN_DURATION_MINUTES as f64,
            MAX_DURATION_MINUTES as f64,
            5.0,
        );
        duration_row.set_title("Session duration (minutes)");
        duration_row.set_subtitle("Length of the focus block started by the global shortcut");
        duration_row.set_value(initial_prefs.effective_duration_minutes(last_duration) as f64);
        group.add(&duration_row);

        let status_row = adw::ActionRow::builder()
            .title("Shortcut status")
            .visible(false)
            .build();
        let status_icon = gtk::Image::builder().valign(gtk::Align::Center).build();
        status_row.add_prefix(&status_icon);
        group.add(&status_row);

        let overlay_row = adw::ActionRow::builder()
            .title("View all keyboard shortcuts")
            .subtitle("Open the shortcuts reference (Ctrl+?)")
            .activatable(true)
            .build();
        overlay_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        {
            let window = ctx.window.clone();
            overlay_row.connect_activated(move |_| {
                if let Some(app) = window.application() {
                    app.activate_action("shortcuts", None);
                }
            });
        }
        group.add(&overlay_row);

        // Helper to refresh status-dependent UI rows.
        let apply_status: Rc<dyn Fn(&HotkeyStatus)> = {
            let enable_row = enable_row.clone();
            let binding_row = binding_row.clone();
            let shortcut_badge = shortcut_badge.clone();
            let bind_btn = bind_btn.clone();
            let status_row = status_row.clone();
            let status_icon = status_icon.clone();
            let state = state.clone();
            Rc::new(move |status: &HotkeyStatus| {
                let prefs_now = state.borrow().clone();
                enable_row.set_sensitive(status.available);

                match status.backend {
                    HotkeyBackendKind::Portal => {
                        binding_row.set_visible(status.available);
                        binding_row.set_title("System shortcut");
                        bind_btn.set_label("Configure…");
                        bind_btn.set_sensitive(status.available && prefs_now.enabled);
                        if let Some(trigger) = status.trigger_description.as_deref() {
                            shortcut_badge.set_label(trigger);
                            binding_row.set_subtitle("Managed by your desktop environment");
                        } else {
                            shortcut_badge.set_label("Not assigned");
                            binding_row.set_subtitle(
                                "Assign a key combination in your desktop's shortcut dialog",
                            );
                        }
                    }
                    HotkeyBackendKind::InAppRecorder => {
                        binding_row.set_visible(status.available);
                        binding_row.set_title("Shortcut keys");
                        bind_btn.set_label("Record…");
                        bind_btn.set_sensitive(status.available && prefs_now.enabled);
                        let label = status
                            .trigger_description
                            .clone()
                            .unwrap_or_else(|| display_accelerator(&prefs_now.accelerator));
                        shortcut_badge.set_label(&label);
                        binding_row.set_subtitle("Press Record and choose a modifier + key combo");
                    }
                    HotkeyBackendKind::Unsupported => {
                        binding_row.set_visible(false);
                    }
                }

                if !status.available {
                    status_row.set_visible(true);
                    status_row.set_title("Global shortcuts unavailable");
                    status_row.set_subtitle(
                        status
                            .detail
                            .as_deref()
                            .unwrap_or("Not supported in this session."),
                    );
                    status_icon.set_icon_name(Some("dialog-information-symbolic"));
                    status_icon.remove_css_class("error");
                } else if status.is_error {
                    status_row.set_visible(true);
                    status_row.set_title("Shortcut registration failed");
                    status_row.set_subtitle(
                        status
                            .detail
                            .as_deref()
                            .unwrap_or("Could not register the global shortcut."),
                    );
                    status_icon.set_icon_name(Some("dialog-warning-symbolic"));
                    status_icon.add_css_class("error");
                } else if let Some(detail) = status.detail.as_deref() {
                    status_row.set_visible(true);
                    status_row.set_title("Shortcut status");
                    status_row.set_subtitle(detail);
                    status_icon.set_icon_name(Some("dialog-information-symbolic"));
                    status_icon.remove_css_class("error");
                } else {
                    status_row.set_visible(false);
                }
            })
        };

        apply_status(&initial_status);
        {
            let apply_status = apply_status.clone();
            ctx.hotkeys.subscribe(move |status| apply_status(status));
        }

        // Toggle switch handler.
        {
            let state = state.clone();
            let ctx = ctx.clone();
            let apply_status = apply_status.clone();
            enable_row.connect_active_notify(move |row| {
                let mut guard = state.borrow_mut();
                guard.enabled = row.is_active();
                let next = guard.clone();
                drop(guard);
                ctx.hotkeys.update_prefs(next);
                apply_status(&ctx.hotkeys.status());
            });
        }

        // Configure / Record button handler.
        {
            let state = state.clone();
            let ctx = ctx.clone();
            let apply_status = apply_status.clone();
            bind_btn.connect_clicked(move |_| {
                let status = ctx.hotkeys.status();
                match status.backend {
                    HotkeyBackendKind::Portal => {
                        ctx.hotkeys.configure(Some(ctx.window.upcast_ref()));
                    }
                    HotkeyBackendKind::InAppRecorder => {
                        open_recorder_dialog(&ctx, &state, &apply_status);
                    }
                    HotkeyBackendKind::Unsupported => {}
                }
            });
        }

        // Target block ComboRow handler.
        {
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
                let mut guard = state.borrow_mut();
                if guard.block_id != selected_id {
                    guard.block_id = selected_id;
                    let next = guard.clone();
                    drop(guard);
                    ctx.hotkeys.update_prefs(next);
                }
            });
        }

        // Duration SpinRow handler.
        {
            let state = state.clone();
            let ctx = ctx.clone();
            duration_row.connect_value_notify(move |row| {
                let minutes =
                    (row.value() as u32).clamp(MIN_DURATION_MINUTES, MAX_DURATION_MINUTES);
                let mut guard = state.borrow_mut();
                if guard.duration_minutes != Some(minutes) {
                    guard.duration_minutes = Some(minutes);
                    let next = guard.clone();
                    drop(guard);
                    ctx.hotkeys.update_prefs(next);
                }
            });
        }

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

fn open_recorder_dialog(
    ctx: &Rc<Ctx>,
    state: &Rc<RefCell<GlobalShortcutPrefs>>,
    apply_status: &Rc<dyn Fn(&HotkeyStatus)>,
) {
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

    let current = display_accelerator(&state.borrow().accelerator);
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

    {
        let dialog = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            dialog.close();
        });
    }

    {
        let dialog = dialog.clone();
        let state = state.clone();
        let ctx = ctx.clone();
        let apply_status = apply_status.clone();
        reset_btn.connect_clicked(move |_| {
            let mut guard = state.borrow_mut();
            guard.accelerator = DEFAULT_GLOBAL_SHORTCUT_ACCEL.to_string();
            let next = guard.clone();
            drop(guard);
            ctx.hotkeys.update_prefs(next);
            apply_status(&ctx.hotkeys.status());
            dialog.close();
        });
    }

    let key_ctrl = gtk::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let dialog = dialog.clone();
        let state = state.clone();
        let ctx = ctx.clone();
        let apply_status = apply_status.clone();
        let feedback = feedback.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::Escape && mods.is_empty() {
                dialog.close();
                return glib::Propagation::Stop;
            }
            match hotkey_from_gdk(key, mods) {
                Ok(parsed) => {
                    let mut guard = state.borrow_mut();
                    guard.accelerator = parsed.to_gtk_accel();
                    let next = guard.clone();
                    drop(guard);
                    ctx.hotkeys.update_prefs(next);
                    let status = ctx.hotkeys.status();
                    apply_status(&status);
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
                        dialog.close();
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
    }
    dialog.add_controller(key_ctrl);
    dialog.present(Some(&ctx.window));
}
