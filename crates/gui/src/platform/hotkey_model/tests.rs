use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Status};
use gtk::gdk;

use super::{
    HotkeyKey, HotkeyModifiers, HotkeyParseError, HotkeyTarget, ParsedHotkey, hotkey_from_gdk,
    parse_accelerator, resolve_hotkey_target,
};
use crate::prefs::{DEFAULT_DURATION_MINUTES, GlobalShortcutPrefs, GuiPrefs, MIN_DURATION_MINUTES};

fn status_with_blocks(ids: &[&str]) -> Status {
    Status {
        blocks: ids
            .iter()
            .map(|id| BlockStatus {
                id: (*id).to_string(),
                config: BlockConfig {
                    name: format!("Block {id}"),
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn parse_accelerator_accepts_valid_combinations_and_normalizes() {
    let parsed = parse_accelerator("<Control><Alt>d").unwrap();
    assert_eq!(
        parsed,
        ParsedHotkey {
            modifiers: HotkeyModifiers {
                ctrl: true,
                alt: true,
                shift: false,
                super_key: false,
            },
            key: HotkeyKey::Letter('D'),
        }
    );
    assert_eq!(parsed.to_gtk_accel(), "<Control><Alt>d");
    assert_eq!(parsed.to_display_label(), "Ctrl+Alt+D");
    assert_eq!(parsed.to_xdg_trigger(), "CTRL+ALT+d");
    assert_eq!(parsed.to_win32(), (0x4000 | 0x0002 | 0x0001, 0x44));

    let fn_key = parse_accelerator("<Primary><Shift>f9").unwrap();
    assert_eq!(fn_key.to_gtk_accel(), "<Control><Shift>F9");
    assert_eq!(fn_key.to_xdg_trigger(), "CTRL+SHIFT+F9");
    assert_eq!(fn_key.to_win32(), (0x4000 | 0x0002 | 0x0004, 0x78));

    let super_digit = parse_accelerator("<Super><Alt>1").unwrap();
    assert_eq!(super_digit.to_gtk_accel(), "<Alt><Super>1");
    assert_eq!(super_digit.to_xdg_trigger(), "ALT+LOGO+1");
    assert_eq!(super_digit.to_win32(), (0x4000 | 0x0001 | 0x0008, 0x31));
}

#[test]
fn parse_accelerator_rejects_invalid_and_unmodified_inputs() {
    assert_eq!(parse_accelerator(""), Err(HotkeyParseError::Empty));
    assert_eq!(parse_accelerator("   "), Err(HotkeyParseError::Empty));
    assert_eq!(
        parse_accelerator("d"),
        Err(HotkeyParseError::MissingModifier)
    );
    assert_eq!(
        parse_accelerator("<Shift>d"),
        Err(HotkeyParseError::MissingModifier)
    );
    assert_eq!(
        parse_accelerator("<Control><Alt>"),
        Err(HotkeyParseError::MissingKey)
    );
    assert_eq!(
        parse_accelerator("<Hyper>d"),
        Err(HotkeyParseError::UnknownModifier("hyper".into()))
    );
    assert_eq!(
        parse_accelerator("<Control>UnknownKey"),
        Err(HotkeyParseError::UnsupportedKey("UnknownKey".into()))
    );
}

#[test]
fn hotkey_from_gdk_validates_live_key_presses() {
    assert_eq!(
        hotkey_from_gdk(gdk::Key::Control_L, gdk::ModifierType::CONTROL_MASK),
        Err(HotkeyParseError::MissingKey)
    );
    assert_eq!(
        hotkey_from_gdk(gdk::Key::d, gdk::ModifierType::SHIFT_MASK),
        Err(HotkeyParseError::MissingModifier)
    );
    let parsed = hotkey_from_gdk(
        gdk::Key::D,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK,
    )
    .unwrap();
    assert_eq!(parsed.to_gtk_accel(), "<Control><Alt>d");
}

#[test]
fn resolve_hotkey_target_handles_configured_last_used_first_and_errors() {
    let status = status_with_blocks(&["b1", "b2"]);

    // Offline daemon returns ServiceOffline.
    let prefs = GuiPrefs::default();
    assert_eq!(
        resolve_hotkey_target(None, &prefs),
        HotkeyTarget::ServiceOffline
    );

    // No blocks returns NoBlocks.
    let empty = status_with_blocks(&[]);
    assert_eq!(
        resolve_hotkey_target(Some(&empty), &prefs),
        HotkeyTarget::NoBlocks
    );

    // Configured block takes priority and uses explicit duration.
    let mut configured = GuiPrefs {
        last_block_id: Some("b1".into()),
        last_duration_minutes: Some(25),
        global_shortcut: GlobalShortcutPrefs {
            enabled: true,
            block_id: Some("b2".into()),
            duration_minutes: Some(45),
            accelerator: "<Control><Alt>d".into(),
        },
        ..Default::default()
    };
    assert_eq!(
        resolve_hotkey_target(Some(&status), &configured),
        HotkeyTarget::Start {
            block_id: "b2".into(),
            duration_minutes: 45,
        }
    );

    // Missing configured block is reported explicitly rather than silently starting another block.
    configured.global_shortcut.block_id = Some("deleted-block".into());
    assert_eq!(
        resolve_hotkey_target(Some(&status), &configured),
        HotkeyTarget::ConfiguredBlockMissing {
            configured_id: "deleted-block".into(),
        }
    );

    // No configured block falls back to last_block_id and last_duration_minutes.
    configured.global_shortcut.block_id = None;
    configured.global_shortcut.duration_minutes = None;
    assert_eq!(
        resolve_hotkey_target(Some(&status), &configured),
        HotkeyTarget::Start {
            block_id: "b1".into(),
            duration_minutes: 25,
        }
    );

    // Deleted last_block_id falls back to the first available block with default duration.
    let stale_last = GuiPrefs {
        last_block_id: Some("gone".into()),
        ..Default::default()
    };
    assert_eq!(
        resolve_hotkey_target(Some(&status), &stale_last),
        HotkeyTarget::Start {
            block_id: "b1".into(),
            duration_minutes: DEFAULT_DURATION_MINUTES,
        }
    );

    // Out-of-range duration is clamped.
    let mut zero_dur = GuiPrefs::default();
    zero_dur.global_shortcut.duration_minutes = Some(0);
    assert_eq!(
        resolve_hotkey_target(Some(&status), &zero_dur),
        HotkeyTarget::Start {
            block_id: "b1".into(),
            duration_minutes: MIN_DURATION_MINUTES,
        }
    );
}
