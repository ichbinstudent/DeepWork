//! Static and action-only Settings sections (Backup, Blocking limits, Help).

use std::rc::Rc;

use adw::prelude::*;

use crate::backup;
use crate::util::{action_button_row, decorative_icon};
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
    let (export_row, export_btn) = action_button_row(
        "Export configuration",
        "Save blocks, schedules, and settings to a JSON file",
        "Export…",
        &[],
        "Export configuration",
    );
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_btn.connect_clicked(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    let (import_row, import_btn) = action_button_row(
        "Import configuration",
        "Import a DeepWork JSON backup, Cold Turkey .ctb export, or LeechBlock .txt file",
        "Import…",
        &[],
        "Import configuration",
    );
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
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
    let (copy_diag_row, copy_diag_btn) = action_button_row(
        "Copy diagnostics",
        "Copy sanitized system, firewall, and browser protection status for bug reports",
        "Copy",
        &[],
        "Copy diagnostics",
    );
    {
        let ctx = ctx.clone();
        copy_diag_btn.connect_clicked(move |_| {
            let status = ctx.store.status();
            let caps = ctx.store.capabilities();
            let report = format_diagnostics(status.as_deref(), &caps, deepwork_core::VERSION);
            gtk::prelude::WidgetExt::display(&ctx.window)
                .clipboard()
                .set_text(&report);
            ctx.toast("Diagnostics copied to clipboard");
        });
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
