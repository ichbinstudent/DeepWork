//! Static and action-only Settings sections (Backup, Blocking limits, Help).

use std::rc::Rc;

use adw::prelude::*;

use crate::backup;
use crate::util::decorative_icon;
use crate::window::Ctx;

use super::display::{LIMITS, format_diagnostics};

/// Build the "Backup and transfer" preferences group.
pub(super) fn backup_group(ctx: &Rc<Ctx>) -> adw::PreferencesGroup {
    let backup_group = adw::PreferencesGroup::builder()
        .title("Backup and transfer")
        .description(
            "Export your blocks, schedules, settings, and statistics to a JSON file, or restore \
             from a backup on another device.",
        )
        .build();
    let include_stats = adw::SwitchRow::builder()
        .title("Include statistics")
        .subtitle("Also include daily focus and blocked-app history when exporting")
        .active(true)
        .build();
    let export_row = adw::ActionRow::builder()
        .title("Export configuration")
        .subtitle("Save blocks, schedules, and settings to a JSON file")
        .activatable(true)
        .build();
    let export_btn = gtk::Button::builder()
        .label("Export…")
        .valign(gtk::Align::Center)
        .build();
    export_row.add_suffix(&export_btn);
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_btn.connect_clicked(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_row.connect_activated(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    let import_row = adw::ActionRow::builder()
        .title("Import configuration")
        .subtitle("Merge or replace blocks and settings from a JSON backup")
        .activatable(true)
        .build();
    let import_btn = gtk::Button::builder()
        .label("Import…")
        .valign(gtk::Align::Center)
        .build();
    import_row.add_suffix(&import_btn);
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
    }
    {
        let ctx = ctx.clone();
        import_row.connect_activated(move |_| backup::import_dialog(&ctx));
    }
    backup_group.add(&include_stats);
    backup_group.add(&export_row);
    backup_group.add(&import_row);
    backup_group
}

/// Build the "What can still get through" preferences group for the current OS.
pub fn limits_group(title: Option<&str>) -> adw::PreferencesGroup {
    let limits = adw::PreferencesGroup::new();
    if let Some(title) = title {
        limits.set_title(title);
    }
    for &(title, text) in LIMITS {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(text)
            .build();
        limits.add(&row);
    }
    limits
}

/// Build the "Help" preferences group (diagnostics export and troubleshooting guide).
pub(super) fn help_group(ctx: &Rc<Ctx>) -> adw::PreferencesGroup {
    let help = adw::PreferencesGroup::builder().title("Help").build();
    let copy_diag_row = adw::ActionRow::builder()
        .title("Copy diagnostics")
        .subtitle("Copy sanitized system, firewall, and browser protection status for bug reports")
        .activatable(true)
        .build();
    let copy_diag_btn = gtk::Button::builder()
        .label("Copy")
        .valign(gtk::Align::Center)
        .build();
    copy_diag_row.add_suffix(&copy_diag_btn);
    {
        let ctx = ctx.clone();
        let copy_action = Rc::new(move || {
            let status = ctx.store.status();
            let caps = ctx.store.capabilities();
            let report = format_diagnostics(status.as_deref(), &caps, deepwork_core::VERSION);
            gtk::prelude::WidgetExt::display(&ctx.window)
                .clipboard()
                .set_text(&report);
            ctx.toast("Diagnostics copied to clipboard");
            ctx.announce(
                "Diagnostics copied to clipboard.",
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        });
        let on_btn = copy_action.clone();
        copy_diag_btn.connect_clicked(move |_| on_btn());
        copy_diag_row.connect_activated(move |_| copy_action());
    }
    help.add(&copy_diag_row);

    let troubleshooting = adw::ActionRow::builder()
        .title("Troubleshooting guide")
        .subtitle("Service status, access errors, and blocking checks")
        .activatable(true)
        .build();
    troubleshooting.add_suffix(&decorative_icon("adw-external-link-symbolic"));
    {
        let window = ctx.window.clone();
        troubleshooting.connect_activated(move |_| {
            gtk::UriLauncher::new(crate::TROUBLESHOOTING_URL).launch(
                Some(&window),
                gtk::gio::Cancellable::NONE,
                |_| {},
            );
        });
    }
    help.add(&troubleshooting);
    help
}
