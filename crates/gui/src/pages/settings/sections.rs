//! Static and action-only Settings sections (Backup, Blocking limits, Help).

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::diagnostics::{
    collect_recent_logs, format_diagnostic_report, format_diagnostics,
};
use gtk::{gio, glib};

use crate::util::{
    AsyncFocusGuard, action_button_row, decorative_icon, has_focus_within, on_click,
};
use crate::window::Ctx;
use crate::{backup, prefs};

use super::display::LIMITS;

/// Build the "Mini-timer" preferences group.
pub(super) fn mini_timer_group() -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Mini-timer")
        .description(
            "A small window with the time left. In a Focus Coach session it also shows your goal \
             and whether you're on track.",
        )
        .build();
    let auto_show = adw::SwitchRow::builder()
        .title("Show when a session starts")
        .subtitle("You can also open and close it on the Focus page or in the tray menu")
        .active(prefs::load_mini_timer_auto_show())
        .build();
    auto_show.connect_active_notify(|row| prefs::save_mini_timer_auto_show(row.is_active()));
    group.add(&auto_show);
    group
}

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
    let export = with!([ctx, include_stats], move || {
        backup::export(ctx.clone(), include_stats.is_active())
    });
    on_click(&export_btn, export);
    let (import_row, import_btn) = action_button_row(
        "Import configuration",
        "Import a DeepWork JSON backup, Cold Turkey .ctb export, or LeechBlock .txt file",
        "Import…",
        &[],
        "Import configuration",
    );
    on_click(
        &import_btn,
        with!([ctx], move || backup::import(ctx.clone())),
    );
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

fn text_report_filters() -> gio::ListStore {
    let text = gtk::FileFilter::new();
    text.set_name(Some("Text files"));
    text.add_mime_type("text/plain");
    text.add_pattern("*.txt");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&text);
    filters.append(&all);
    filters
}

pub(super) fn run_diagnostic_report_export(
    ctx: &Rc<Ctx>,
    trigger: &gtk::Button,
    file: gio::File,
    focus_guard: AsyncFocusGuard,
    collect_logs: impl FnOnce() -> String + Send + 'static,
) {
    let status = ctx.store.status().map(|s| (*s).clone());
    let caps = ctx.store.capabilities();
    let err = ctx.store.error();
    let (tx, rx) = async_channel::bounded::<String>(1);
    trigger.set_sensitive(false);
    std::thread::spawn(move || {
        let logs = collect_logs();
        let report = format_diagnostic_report(
            status.as_ref(),
            &caps,
            err.as_ref(),
            deepwork_core::VERSION,
            Some(&logs),
        );
        let _ = tx.send_blocking(report);
    });
    let ctx2 = ctx.clone();
    let trigger2 = trigger.clone();
    glib::spawn_future_local(async move {
        let report = rx.recv().await;
        trigger2.set_sensitive(true);
        focus_guard.restore();
        let Ok(report) = report else { return };
        let bytes = format!("{report}\n").into_bytes();
        if let Err(e) = file.replace_contents(
            &bytes,
            None,
            false,
            gio::FileCreateFlags::REPLACE_DESTINATION,
            gio::Cancellable::NONE,
        ) {
            ctx2.toast_error(&format!("Couldn't save diagnostic report: {e}"));
            return;
        }
        let name = file
            .basename()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "deepwork-diagnostics.txt".into());
        ctx2.toast(&format!("Saved diagnostic report to {name}"));
    });
}

fn save_diagnostic_report_dialog(ctx: &Rc<Ctx>, trigger: &gtk::Button) {
    let dialog_focus_guard = AsyncFocusGuard::capture(trigger);
    let dialog = gtk::FileDialog::builder()
        .title("Save Diagnostic Report")
        .modal(true)
        .initial_name("deepwork-diagnostics.txt")
        .filters(&text_report_filters())
        .build();
    dialog.save(
        Some(&ctx.window.clone()),
        gio::Cancellable::NONE,
        with!([ctx, trigger], move |res| {
            let Ok(file) = res else { return };
            let focus_guard = if has_focus_within(&trigger) {
                AsyncFocusGuard::capture(&trigger)
            } else {
                dialog_focus_guard.clone()
            };
            run_diagnostic_report_export(&ctx, &trigger, file, focus_guard, collect_recent_logs);
        }),
    );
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
    copy_diag_btn.connect_clicked(with!([ctx], move |_| {
        let status = ctx.store.status();
        let caps = ctx.store.capabilities();
        let err = ctx.store.error();
        let report = format_diagnostics(
            status.as_deref(),
            &caps,
            err.as_ref(),
            deepwork_core::VERSION,
        );
        gtk::prelude::WidgetExt::display(&ctx.window)
            .clipboard()
            .set_text(&report);
        ctx.toast("Diagnostics copied to clipboard");
    }));
    help.add(&copy_diag_row);

    let (save_diag_row, save_diag_btn) = action_button_row(
        "Save diagnostic report…",
        "Save sanitized system status and recent service logs to a text file",
        "Save…",
        &[],
        "Save diagnostic report",
    );
    save_diag_btn.connect_clicked(with!([ctx], move |btn| {
        save_diagnostic_report_dialog(&ctx, btn);
    }));
    help.add(&save_diag_row);

    let limits_row = adw::ActionRow::builder()
        .title("Blocking limits")
        .subtitle("See what can still bypass blocking on this system")
        .activatable(true)
        .build();
    limits_row.add_suffix(&decorative_icon("go-next-symbolic"));
    limits_row.connect_activated(with!([window = ctx.window], move |_| {
        crate::dialogs::blocking_limits(Some(&window));
    }));
    help.add(&limits_row);

    let troubleshooting = adw::ActionRow::builder()
        .title("Troubleshooting guide")
        .subtitle("Service status, access errors, and blocking checks")
        .activatable(true)
        .build();
    troubleshooting.add_suffix(&decorative_icon("adw-external-link-symbolic"));
    troubleshooting.connect_activated(with!([window = ctx.window], move |_| {
        gtk::UriLauncher::new(crate::TROUBLESHOOTING_URL).launch(
            Some(&window),
            gtk::gio::Cancellable::NONE,
            |_| {},
        );
    }));
    help.add(&troubleshooting);
    help
}
