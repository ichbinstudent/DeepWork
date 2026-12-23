//! Keyboard shortcuts overlay built with `gtk::ShortcutsWindow` (GTK 4.14).

use gtk::prelude::*;

use crate::platform::hotkey_model::{HotkeyStatus, parse_accelerator};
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

/// Resolve the accelerator string displayed for the global focus-start entry.
pub(crate) fn global_shortcut_accelerator(
    prefs: &GlobalShortcutPrefs,
    status: &HotkeyStatus,
) -> Option<String> {
    if !prefs.enabled {
        return None;
    }
    if let Some(trigger) = status.trigger_description.as_deref()
        && let Ok(parsed) = parse_accelerator(trigger)
    {
        return Some(parsed.to_gtk_accel());
    }
    parse_accelerator(&prefs.accelerator)
        .ok()
        .map(|p| p.to_gtk_accel())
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
    if let Some(accel) = global_shortcut_accelerator(prefs, status) {
        let subtitle = if status.registered {
            "Works from any application"
        } else {
            "Configure in Settings"
        };
        let item = gtk::ShortcutsShortcut::builder()
            .title("Start focus block")
            .subtitle(subtitle)
            .accelerator(&accel)
            .visible(true)
            .build();
        global_group.add_shortcut(&item);
    } else if let Some(trigger) = status.trigger_description.as_deref()
        && prefs.enabled
        && status.registered
    {
        let item = gtk::ShortcutsShortcut::builder()
            .title("Start focus block")
            .subtitle(format!("System shortcut: {trigger}"))
            .visible(true)
            .build();
        global_group.add_shortcut(&item);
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
            ("Freeze", "<Control>2"),
            ("Statistics", "<Control>3"),
            ("Settings", "<Control>4"),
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
