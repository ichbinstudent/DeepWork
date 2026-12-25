//! Exports and imports of configuration backups.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::import::{
    CompetitorSummary, ImportDecodeError, LoadedImport, competitor_summary_clauses,
    decode_import_bytes, import_report_clauses,
};
use deepwork_core::protocol::{ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME};
use gtk::gio;

use crate::dialogs::explain;
use crate::util::{
    ReadError, answer, file_dialog, file_name, plural, read_file, spawn, write_file,
};
use crate::window::Ctx;

fn format_report_toast(report: &ImportReport) -> String {
    let parts = import_report_clauses(report);
    if parts.is_empty() {
        "Configuration imported".into()
    } else {
        format!("Imported: {}", parts.join(", "))
    }
}

fn format_decode_error(err: &ImportDecodeError) -> String {
    match err {
        ImportDecodeError::TooLarge { max_bytes } => {
            format!(
                "Backup file exceeds the {} MiB transfer limit",
                max_bytes >> 20
            )
        }
        ImportDecodeError::InvalidBackupJson(e) => format!("Invalid backup JSON: {e}"),
        ImportDecodeError::UnrecognizedFormat(msg) => msg.clone(),
        ImportDecodeError::Io(e) => format!("Couldn't read backup file: {e}"),
    }
}

/// Writes a backup. Returns what to say about it.
async fn save(file: &gio::File, bundle: ExportBundle) -> Result<String, String> {
    let mut what = plural(bundle.blocks.len(), "block", "blocks");
    if let Some(stats) = &bundle.stats {
        what += &format!(" and {} of statistics", plural(stats.len(), "day", "days"));
    }
    let json = gio::spawn_blocking(move || serde_json::to_string_pretty(&bundle)).await;
    let json = json.map_err(|_| "Couldn't format backup JSON: worker exited unexpectedly")?;
    let json = json.map_err(|e| format!("Couldn't format backup JSON: {e}"))?;
    let written = write_file(file, (json + "\n").into()).await;
    written.map_err(|e| format!("Couldn't save backup: {e}"))?;
    Ok(format!("Exported {what} to {}", file_name(file)))
}

async fn load(file: &gio::File) -> Result<LoadedImport, String> {
    let bytes = read_file(file, MAX_IPC_FRAME).await.map_err(|e| match e {
        ReadError::TooLarge(max_bytes) => {
            format_decode_error(&ImportDecodeError::TooLarge { max_bytes })
        }
        ReadError::Io(e) => format!("Couldn't read backup file: {e}"),
    })?;
    let loaded = gio::spawn_blocking(move || decode_import_bytes(&bytes)).await;
    let loaded = loaded.map_err(|_| "Couldn't read backup file: worker exited unexpectedly")?;
    loaded.map_err(|e| format_decode_error(&e))
}

/// Lets the user choose a file, and saves the configuration to it, with all
/// statistics if wanted.
pub async fn export(ctx: Rc<Ctx>, include_stats: bool) {
    let kinds = ["application/json", "*.json"];
    let dialog = file_dialog("Export Configuration", "JSON backups", &kinds);
    dialog.set_initial_name(Some("deepwork-backup.json"));
    let Ok(file) = dialog.save_future(Some(&ctx.window)).await else {
        return;
    };
    if let Some(bundle) = ctx.act(move |c| c.export_config(include_stats)).await {
        match save(&file, bundle).await {
            Ok(done) => ctx.toast(&done),
            Err(why) => ctx.toast_error(&why),
        }
    }
}

/// Lets the user choose a backup or the export of another blocker, asks how to
/// import it, and does so.
pub async fn import(ctx: Rc<Ctx>) {
    let kinds = ["application/json", "text/plain", "*.json", "*.ctb", "*.txt"];
    let dialog = file_dialog("Import Configuration", "Backups & blocklists", &kinds);
    let Ok(file) = dialog.open_future(Some(&ctx.window)).await else {
        return;
    };
    let LoadedImport { bundle, competitor } = match load(&file).await {
        Ok(loaded) => loaded,
        Err(why) => return ctx.toast_error(&why),
    };
    let days = bundle.stats.as_ref().map_or(0, |stats| stats.len());
    let days = (days > 0).then(|| plural(days, "day", "days"));
    let content = describe(bundle.blocks.len(), days.as_deref(), competitor.as_ref());
    let dialog = adw::AlertDialog::new(Some("Import configuration?"), Some(&content));
    dialog.add_responses(&[
        ("cancel", "Cancel"),
        ("replace", "Replace All"),
        ("merge", "Merge"),
    ]);
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("merge"));
    dialog.set_close_response("cancel");
    let stats = days.map(|days| {
        let label = format!("Also import statistics ({days})");
        gtk::CheckButton::builder()
            .label(label)
            .active(true)
            .build()
    });
    dialog.set_extra_child(stats.as_ref());
    let mode = match answer(&dialog, &ctx.window, &[]).await.as_str() {
        "merge" => ImportMode::Merge,
        "replace" => ImportMode::Replace,
        _ => return,
    };
    let with_stats = stats.is_some_and(|stats| stats.is_active());
    let import = ctx.act(move |c| c.import_config(bundle, mode, with_stats));
    let Some(report) = import.await else { return };
    if with_stats {
        spawn(ctx.store.refresh_stats());
    }
    ctx.toast(&format_report_toast(&report));
    if !report.warnings.is_empty() {
        explain(
            &ctx,
            "Import completed with warnings",
            &report.warnings.join("\n\n"),
        );
    }
}

fn describe(blocks: usize, days: Option<&str>, competitor: Option<&CompetitorSummary>) -> String {
    let blocks = plural(blocks, "block", "blocks");
    let content = match (competitor, days) {
        (Some(summary), _) => {
            let details = competitor_summary_clauses(summary, "website", "websites").join(", ");
            format!(
                "Detected {} export: {blocks} ({details}).",
                summary.format.label()
            )
        }
        (_, Some(days)) => {
            format!("This backup contains {blocks}, global settings, and {days} of statistics.")
        }
        _ => format!("This backup contains {blocks} and global settings."),
    };
    format!(
        "{content}\n\n\
         Merge adds new blocks and updates matching ones while keeping existing blocks. \
         Replace All removes existing blocks first (refused while any block is locked or frozen)."
    )
}

#[cfg(test)]
mod tests;
