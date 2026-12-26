//! Keyboard shortcuts overlay built with `gtk::ShortcutsWindow` (GTK 4.14).

use gtk::prelude::*;

use crate::platform::hotkey_model::{
    HotkeyBackendKind, HotkeyStatus, parse_accelerator, parse_trigger_description,
};
use crate::prefs::GlobalShortcutPrefs;

fn shortcut_item(title: &str, accelerator: &str) -> gtk::ShortcutsShortcut {
    gtk::ShortcutsShortcut::builder()
        .title(title)
        .accelerator(accelerator)
        .visible(true)
        .build()
}

fn shortcut_group(title: &str, items: &[(&str, &str)]) -> gtk::ShortcutsGroup {
    let group = gtk::ShortcutsGroup::builder()
        .title(title)
        .visible(true)
        .build();
    for &(label, accel) in items {
        group.add_shortcut(&shortcut_item(label, accel));
    }
    group
}

const GLOBAL_SUBTITLE_ACTIVE: &str = "Works from any application";
const GLOBAL_SUBTITLE_UNASSIGNED: &str = "Not assigned. Configure in Settings";
const GLOBAL_SUBTITLE_INACTIVE: &str = "Not active. Configure in Settings";

/// Resolved display state for the global focus-start entry in the shortcuts overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlobalShortcutDisplay {
    pub accelerator: Option<String>,
    pub subtitle: String,
}

fn parse_trigger_to_gtk_accel(trigger: &str) -> Option<String> {
    parse_trigger_description(trigger)
        .or_else(|_| parse_accelerator(trigger))
        .ok()
        .map(|parsed| parsed.to_gtk_accel())
}

/// Resolve the display entry for the global focus-start shortcut based on backend and live status.
pub(crate) fn resolve_global_shortcut_display(
    prefs: &GlobalShortcutPrefs,
    status: &HotkeyStatus,
) -> Option<GlobalShortcutDisplay> {
    if !prefs.enabled || !status.available || status.backend == HotkeyBackendKind::Unsupported {
        return None;
    }

    match status.backend {
        HotkeyBackendKind::Unsupported => None,
        HotkeyBackendKind::Portal => {
            if !status.registered {
                return Some(GlobalShortcutDisplay {
                    accelerator: None,
                    subtitle: GLOBAL_SUBTITLE_UNASSIGNED.to_string(),
                });
            }
            let Some(trigger) = status
                .trigger_description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Some(GlobalShortcutDisplay {
                    accelerator: None,
                    subtitle: GLOBAL_SUBTITLE_UNASSIGNED.to_string(),
                });
            };
            if let Some(accel) = parse_trigger_to_gtk_accel(trigger) {
                Some(GlobalShortcutDisplay {
                    accelerator: Some(accel),
                    subtitle: GLOBAL_SUBTITLE_ACTIVE.to_string(),
                })
            } else {
                Some(GlobalShortcutDisplay {
                    accelerator: None,
                    subtitle: format!("System shortcut: {trigger}"),
                })
            }
        }
        HotkeyBackendKind::InAppRecorder => {
            if !status.registered {
                let subtitle = if status.is_error {
                    GLOBAL_SUBTITLE_INACTIVE
                } else {
                    GLOBAL_SUBTITLE_UNASSIGNED
                };
                return Some(GlobalShortcutDisplay {
                    accelerator: None,
                    subtitle: subtitle.to_string(),
                });
            }
            if let Ok(parsed) = parse_accelerator(&prefs.accelerator) {
                return Some(GlobalShortcutDisplay {
                    accelerator: Some(parsed.to_gtk_accel()),
                    subtitle: GLOBAL_SUBTITLE_ACTIVE.to_string(),
                });
            }
            if let Some(trigger) = status
                .trigger_description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(accel) = parse_trigger_to_gtk_accel(trigger) {
                    return Some(GlobalShortcutDisplay {
                        accelerator: Some(accel),
                        subtitle: GLOBAL_SUBTITLE_ACTIVE.to_string(),
                    });
                }
                return Some(GlobalShortcutDisplay {
                    accelerator: None,
                    subtitle: format!("System shortcut: {trigger}"),
                });
            }
            Some(GlobalShortcutDisplay {
                accelerator: None,
                subtitle: GLOBAL_SUBTITLE_UNASSIGNED.to_string(),
            })
        }
    }
}

/// Present the `gtk::ShortcutsWindow` listing Global, Navigation, and Block Editor shortcuts.
pub fn present_shortcuts_window(
    parent: Option<&gtk::Window>,
    prefs: &GlobalShortcutPrefs,
    status: &HotkeyStatus,
) -> gtk::ShortcutsWindow {
    let section = gtk::ShortcutsSection::builder()
        .section_name("shortcuts")
        .max_height(12)
        .visible(true)
        .build();

    let global_group = gtk::ShortcutsGroup::builder()
        .title("Global")
        .visible(true)
        .build();
    if let Some(entry) = resolve_global_shortcut_display(prefs, status) {
        let mut builder = gtk::ShortcutsShortcut::builder()
            .title("Start focus block")
            .subtitle(&entry.subtitle)
            .visible(true);
        if let Some(accel) = entry.accelerator.as_deref() {
            builder = builder.accelerator(accel);
        }
        global_group.add_shortcut(&builder.build());
    }
    for &(label, accel) in &[
        ("Keyboard shortcuts", "<Control>question"),
        ("Close window", "<Control>w"),
        ("Quit DeepWork", "<Control>q"),
    ] {
        global_group.add_shortcut(&shortcut_item(label, accel));
    }
    section.add_group(&global_group);

    let navigation_group = shortcut_group(
        "Navigation",
        &[
            ("Focus", "<Control>1"),
            ("Coach", "<Control>2"),
            ("Freeze", "<Control>3"),
            ("Statistics", "<Control>4"),
            ("Settings", "<Control>5"),
            ("Search blocks", "<Control>f"),
            ("New block", "<Control>n"),
        ],
    );
    section.add_group(&navigation_group);

    let editor_group = shortcut_group(
        "Block Editor",
        &[
            ("Save block", "<Control>s"),
            ("Leave editor", "Escape <Alt>Left"),
        ],
    );
    section.add_group(&editor_group);

    let mut builder = gtk::ShortcutsWindow::builder().modal(true);
    if let Some(win) = parent {
        builder = builder.transient_for(win);
    }
    let window = builder.build();
    window.add_section(&section);
    window.present();
    window
}

#[cfg(test)]
mod tests;
