use super::{GlobalShortcutDisplay, resolve_global_shortcut_display};
use crate::platform::hotkey_model::{HotkeyBackendKind, HotkeyStatus};
use crate::prefs::GlobalShortcutPrefs;

fn enabled_prefs() -> GlobalShortcutPrefs {
    GlobalShortcutPrefs {
        enabled: true,
        ..Default::default()
    }
}

fn portal_status(
    available: bool,
    registered: bool,
    trigger_description: Option<&str>,
) -> HotkeyStatus {
    HotkeyStatus {
        backend: HotkeyBackendKind::Portal,
        available,
        registered,
        trigger_description: trigger_description.map(ToString::to_string),
        detail: None,
        is_error: false,
    }
}

fn in_app_status(
    available: bool,
    registered: bool,
    trigger_description: Option<&str>,
    is_error: bool,
) -> HotkeyStatus {
    HotkeyStatus {
        backend: HotkeyBackendKind::InAppRecorder,
        available,
        registered,
        trigger_description: trigger_description.map(ToString::to_string),
        detail: is_error.then(|| "Shortcut already in use.".to_string()),
        is_error,
    }
}

#[test]
fn portal_registered_with_parseable_trigger_renders_keycaps_without_default_fallback() {
    let prefs = enabled_prefs();
    let status = portal_status(true, true, Some("Super+Shift+F"));

    let display = resolve_global_shortcut_display(&prefs, &status).unwrap();
    assert_eq!(
        display,
        GlobalShortcutDisplay {
            accelerator: Some("<Shift><Super>f".to_string()),
            subtitle: "Works from any application".to_string(),
        }
    );
    assert_ne!(display.accelerator.as_deref(), Some("<Control><Alt>d"));

    let ctrl_alt =
        resolve_global_shortcut_display(&prefs, &portal_status(true, true, Some("CTRL+ALT+d")))
            .unwrap();
    assert_eq!(
        ctrl_alt,
        GlobalShortcutDisplay {
            accelerator: Some("<Control><Alt>d".to_string()),
            subtitle: "Works from any application".to_string(),
        }
    );
}

#[test]
fn portal_registered_with_unparseable_trigger_uses_system_shortcut_subtitle() {
    let prefs = enabled_prefs();

    let localized =
        resolve_global_shortcut_display(&prefs, &portal_status(true, true, Some("Strg+Alt+D")))
            .unwrap();
    assert_eq!(
        localized,
        GlobalShortcutDisplay {
            accelerator: None,
            subtitle: "System shortcut: Strg+Alt+D".to_string(),
        }
    );

    let media_key =
        resolve_global_shortcut_display(&prefs, &portal_status(true, true, Some("XF86Launch1")))
            .unwrap();
    assert_eq!(
        media_key,
        GlobalShortcutDisplay {
            accelerator: None,
            subtitle: "System shortcut: XF86Launch1".to_string(),
        }
    );
}

#[test]
fn portal_unassigned_never_falls_back_to_default_accelerator() {
    let prefs = enabled_prefs();
    let status = portal_status(true, false, None);

    let display = resolve_global_shortcut_display(&prefs, &status).unwrap();
    assert_eq!(
        display,
        GlobalShortcutDisplay {
            accelerator: None,
            subtitle: "Not assigned. Configure in Settings".to_string(),
        }
    );
}

#[test]
fn portal_unavailable_hides_global_shortcut_entry() {
    let prefs = enabled_prefs();
    let status = portal_status(false, false, None);

    assert_eq!(resolve_global_shortcut_display(&prefs, &status), None);
}

#[test]
fn disabled_preferences_hide_global_shortcut_entry() {
    let prefs = GlobalShortcutPrefs {
        enabled: false,
        ..Default::default()
    };

    assert_eq!(
        resolve_global_shortcut_display(&prefs, &portal_status(true, true, Some("Super+Shift+F"))),
        None
    );
    assert_eq!(
        resolve_global_shortcut_display(
            &prefs,
            &in_app_status(true, true, Some("Ctrl+Alt+D"), false)
        ),
        None
    );
}

#[test]
fn in_app_recorder_registered_renders_prefs_accelerator_keycaps() {
    let prefs = enabled_prefs();
    let status = in_app_status(true, true, Some("Ctrl+Alt+D"), false);

    assert_eq!(
        resolve_global_shortcut_display(&prefs, &status),
        Some(GlobalShortcutDisplay {
            accelerator: Some("<Control><Alt>d".to_string()),
            subtitle: "Works from any application".to_string(),
        })
    );
}

#[test]
fn in_app_recorder_registration_error_shows_unregistered_state_without_keycaps() {
    let prefs = enabled_prefs();
    let status = in_app_status(true, false, None, true);

    assert_eq!(
        resolve_global_shortcut_display(&prefs, &status),
        Some(GlobalShortcutDisplay {
            accelerator: None,
            subtitle: "Not active. Configure in Settings".to_string(),
        })
    );
}

#[test]
fn unsupported_backend_hides_global_shortcut_entry() {
    let prefs = enabled_prefs();
    let status = HotkeyStatus::unsupported("Not supported on this platform.");

    assert_eq!(resolve_global_shortcut_display(&prefs, &status), None);
}
