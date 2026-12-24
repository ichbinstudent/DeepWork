use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Status};

use crate::platform::hotkey_model::{HotkeyBackendKind, HotkeyStatus};
use crate::prefs::GlobalShortcutPrefs;

use super::{
    BindingRowView, ShortcutsStatusView, StatusRowView, TargetBlockOption, build_status_view,
    build_target_options, display_accelerator,
};

fn status_for(backend: HotkeyBackendKind) -> HotkeyStatus {
    HotkeyStatus {
        backend,
        available: true,
        registered: true,
        trigger_description: None,
        detail: None,
        is_error: false,
    }
}

fn block_status(id: &str, name: &str) -> BlockStatus {
    BlockStatus {
        id: id.to_string(),
        config: BlockConfig {
            name: name.to_string(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn build_status_view_portal_assigned_and_unassigned() {
    let enabled_prefs = GlobalShortcutPrefs {
        enabled: true,
        ..Default::default()
    };
    let assigned = HotkeyStatus {
        trigger_description: Some("Ctrl+Alt+D".into()),
        ..status_for(HotkeyBackendKind::Portal)
    };
    assert_eq!(
        build_status_view(&assigned, &enabled_prefs),
        ShortcutsStatusView {
            enable_sensitive: true,
            binding: BindingRowView {
                visible: true,
                title: "System shortcut",
                subtitle: "Managed by your desktop environment",
                badge_label: "Ctrl+Alt+D".into(),
                button_label: "Configure…",
                button_sensitive: true,
            },
            status_row: None,
        }
    );

    let disabled_prefs = GlobalShortcutPrefs {
        enabled: false,
        ..Default::default()
    };
    let unassigned = status_for(HotkeyBackendKind::Portal);
    assert_eq!(
        build_status_view(&unassigned, &disabled_prefs),
        ShortcutsStatusView {
            enable_sensitive: true,
            binding: BindingRowView {
                visible: true,
                title: "System shortcut",
                subtitle: "Assign a key combination in your desktop's shortcut dialog",
                badge_label: "Not assigned".into(),
                button_label: "Configure…",
                button_sensitive: false,
            },
            status_row: None,
        }
    );
}

#[test]
fn build_status_view_in_app_recorder_uses_trigger_or_accelerator_fallback() {
    let prefs = GlobalShortcutPrefs {
        enabled: true,
        accelerator: "<Control><Shift>f".into(),
        ..Default::default()
    };

    let with_trigger = HotkeyStatus {
        trigger_description: Some("Custom Trigger".into()),
        ..status_for(HotkeyBackendKind::InAppRecorder)
    };
    assert_eq!(
        build_status_view(&with_trigger, &prefs),
        ShortcutsStatusView {
            enable_sensitive: true,
            binding: BindingRowView {
                visible: true,
                title: "Shortcut keys",
                subtitle: "Press Record and choose a modifier + key combo",
                badge_label: "Custom Trigger".into(),
                button_label: "Record…",
                button_sensitive: true,
            },
            status_row: None,
        }
    );

    let fallback = status_for(HotkeyBackendKind::InAppRecorder);
    let view = build_status_view(&fallback, &prefs);
    assert_eq!(view.binding.badge_label, "Ctrl+Shift+F");
    assert!(view.binding.button_sensitive);

    let disabled = GlobalShortcutPrefs {
        enabled: false,
        ..prefs
    };
    assert!(
        !build_status_view(&fallback, &disabled)
            .binding
            .button_sensitive
    );
}

#[test]
fn build_status_view_unsupported_hides_binding_row() {
    let prefs = GlobalShortcutPrefs {
        enabled: true,
        ..Default::default()
    };
    let unsupported = HotkeyStatus {
        backend: HotkeyBackendKind::Unsupported,
        available: false,
        registered: false,
        trigger_description: None,
        detail: Some("Global shortcuts require a supported desktop.".into()),
        is_error: false,
    };
    let view = build_status_view(&unsupported, &prefs);
    assert!(!view.enable_sensitive);
    assert!(!view.binding.visible);
    assert!(!view.binding.button_sensitive);
    assert_eq!(
        view.status_row,
        Some(StatusRowView {
            title: "Global shortcuts unavailable",
            subtitle: "Global shortcuts require a supported desktop.".into(),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    );
}

#[test]
fn build_status_view_status_row_states_and_precedence() {
    let prefs = GlobalShortcutPrefs {
        enabled: true,
        ..Default::default()
    };

    // Unavailable without detail uses fallback message and takes precedence over is_error.
    let unavailable = HotkeyStatus {
        available: false,
        is_error: true,
        detail: None,
        ..status_for(HotkeyBackendKind::Portal)
    };
    let unavailable_view = build_status_view(&unavailable, &prefs);
    assert!(!unavailable_view.enable_sensitive);
    assert!(!unavailable_view.binding.visible);
    assert!(!unavailable_view.binding.button_sensitive);
    assert_eq!(
        unavailable_view.status_row,
        Some(StatusRowView {
            title: "Global shortcuts unavailable",
            subtitle: "Not supported in this session.".into(),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    );

    // Error state with and without custom detail.
    let error_default = HotkeyStatus {
        is_error: true,
        detail: None,
        ..status_for(HotkeyBackendKind::InAppRecorder)
    };
    assert_eq!(
        build_status_view(&error_default, &prefs).status_row,
        Some(StatusRowView {
            title: "Shortcut registration failed",
            subtitle: "Could not register the global shortcut.".into(),
            icon_name: "dialog-warning-symbolic",
            is_error: true,
        })
    );

    let error_custom = HotkeyStatus {
        is_error: true,
        detail: Some("Already registered by another app.".into()),
        ..status_for(HotkeyBackendKind::InAppRecorder)
    };
    assert_eq!(
        build_status_view(&error_custom, &prefs).status_row,
        Some(StatusRowView {
            title: "Shortcut registration failed",
            subtitle: "Already registered by another app.".into(),
            icon_name: "dialog-warning-symbolic",
            is_error: true,
        })
    );

    // Informational detail when available and not an error.
    let detail_status = HotkeyStatus {
        detail: Some("Press Configure to change the system shortcut.".into()),
        ..status_for(HotkeyBackendKind::Portal)
    };
    assert_eq!(
        build_status_view(&detail_status, &prefs).status_row,
        Some(StatusRowView {
            title: "Shortcut status",
            subtitle: "Press Configure to change the system shortcut.".into(),
            icon_name: "dialog-information-symbolic",
            is_error: false,
        })
    );
}

#[test]
fn build_target_options_handles_offline_matching_and_deleted_blocks() {
    // Offline without a configured block.
    let (options, selected) = build_target_options(None, None);
    assert_eq!(selected, 0);
    assert_eq!(
        options,
        vec![TargetBlockOption {
            id: None,
            label: "Last used block".into(),
        }]
    );

    // Offline with a configured block preserves it as missing/deleted.
    let (options, selected) = build_target_options(None, Some("gone-id"));
    assert_eq!(selected, 1);
    assert_eq!(
        options,
        vec![
            TargetBlockOption {
                id: None,
                label: "Last used block".into(),
            },
            TargetBlockOption {
                id: Some("gone-id".into()),
                label: "Missing block (deleted)".into(),
            },
        ]
    );

    // Online with matching configured block selects its index.
    let status = Status {
        blocks: vec![
            block_status("work", "Deep Work"),
            block_status("study", "Study"),
        ],
        ..Default::default()
    };
    let (options, selected) = build_target_options(Some(&status), Some("study"));
    assert_eq!(selected, 2);
    assert_eq!(
        options,
        vec![
            TargetBlockOption {
                id: None,
                label: "Last used block".into(),
            },
            TargetBlockOption {
                id: Some("work".into()),
                label: "Deep Work".into(),
            },
            TargetBlockOption {
                id: Some("study".into()),
                label: "Study".into(),
            },
        ]
    );

    // Online with a deleted configured block appends the missing sentinel.
    let (options, selected) = build_target_options(Some(&status), Some("deleted-block"));
    assert_eq!(selected, 3);
    assert_eq!(
        options.last(),
        Some(&TargetBlockOption {
            id: Some("deleted-block".into()),
            label: "Missing block (deleted)".into(),
        })
    );
}

#[test]
fn display_accelerator_formats_valid_and_falls_back_on_invalid() {
    assert_eq!(display_accelerator("<Control><Alt>d"), "Ctrl+Alt+D");
    assert_eq!(display_accelerator("<Control><Shift>F5"), "Ctrl+Shift+F5");
    assert_eq!(display_accelerator("not-a-shortcut"), "not-a-shortcut");
}
