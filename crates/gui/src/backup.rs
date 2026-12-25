//! Export and import dialogs for versioned JSON configuration backups.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::import::{
    CompetitorSummary, ImportDecodeError, LoadedImport, competitor_summary_clauses,
    decode_import_bytes, import_report_clauses,
};
use deepwork_core::protocol::{ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME};
use gtk::{gio, glib};

use crate::util::{ReadImportError, plural, read_file_bounded_async, write_file_bytes_async};
use crate::window::Ctx;

fn json_filters() -> gio::ListStore {
    let json = gtk::FileFilter::new();
    json.set_name(Some("JSON backups"));
    json.add_mime_type("application/json");
    json.add_pattern("*.json");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&json);
    filters.append(&all);
    filters
}

fn import_filters() -> gio::ListStore {
    let supported = gtk::FileFilter::new();
    supported.set_name(Some("Backups & blocklists"));
    supported.add_mime_type("application/json");
    supported.add_mime_type("text/plain");
    supported.add_pattern("*.json");
    supported.add_pattern("*.ctb");
    supported.add_pattern("*.txt");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&supported);
    filters.append(&all);
    filters
}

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

#[derive(Debug)]
enum BackupLoadError {
    Cancelled,
    Message(String),
}

async fn save_export_bundle_async(
    file: &gio::File,
    bundle: ExportBundle,
) -> Result<String, String> {
    let blocks_len = bundle.blocks.len();
    let stats_days = bundle.stats.as_ref().map(|s| s.len());

    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let res = serde_json::to_vec_pretty(&bundle).map(|mut b| {
            b.push(b'\n');
            b
        });
        let _ = tx.send_blocking(res);
    });
    let bytes = match rx.recv().await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => return Err(format!("Couldn't format backup JSON: {e}")),
        Err(_) => return Err("Couldn't format backup JSON: worker exited unexpectedly".into()),
    };

    if let Err(e) = write_file_bytes_async(file, bytes).await {
        return Err(format!("Couldn't save backup: {e}"));
    }

    let name = file
        .basename()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "backup.json".into());
    let blocks_str = plural(blocks_len, "block", "blocks");
    let msg = if let Some(days) = stats_days {
        format!(
            "Exported {blocks_str} and {} of statistics to {name}",
            plural(days, "day", "days")
        )
    } else {
        format!("Exported {blocks_str} to {name}")
    };
    Ok(msg)
}

async fn load_import_file_async(
    file: &gio::File,
    max_bytes: usize,
) -> Result<LoadedImport, BackupLoadError> {
    let bytes = match read_file_bounded_async(file, max_bytes, gio::Cancellable::NONE).await {
        Ok(bytes) => bytes,
        Err(ReadImportError::Cancelled) => return Err(BackupLoadError::Cancelled),
        Err(ReadImportError::TooLarge(limit)) => {
            return Err(BackupLoadError::Message(format_decode_error(
                &ImportDecodeError::TooLarge { max_bytes: limit },
            )));
        }
        Err(ReadImportError::Io(e)) => {
            return Err(BackupLoadError::Message(format!(
                "Couldn't read backup file: {e}"
            )));
        }
    };

    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(decode_import_bytes(&bytes));
    });
    match rx.recv().await {
        Ok(Ok(loaded)) => Ok(loaded),
        Ok(Err(err)) => Err(BackupLoadError::Message(format_decode_error(&err))),
        Err(_) => Err(BackupLoadError::Cancelled),
    }
}

/// Prompt the user for a destination JSON file and export configuration (and
/// optionally full statistics history) from the daemon.
pub fn export_dialog(ctx: &Rc<Ctx>, include_stats: bool, default_name: &str) {
    let dialog = gtk::FileDialog::builder()
        .title("Export Configuration")
        .modal(true)
        .initial_name(default_name)
        .filters(&json_filters())
        .build();
    dialog.save(
        Some(&ctx.window.clone()),
        gio::Cancellable::NONE,
        with!([ctx], move |res| {
            let Ok(file) = res else { return };
            let ctx2 = ctx.clone();
            ctx.act(
                move |c| c.export_config(include_stats),
                move |bundle| {
                    let Some(bundle) = bundle else { return };
                    let ctx3 = ctx2.clone();
                    let file = file.clone();
                    glib::spawn_future_local(async move {
                        match save_export_bundle_async(&file, bundle).await {
                            Ok(msg) => ctx3.toast(&msg),
                            Err(err) => ctx3.toast_error(&err),
                        }
                    });
                },
            );
        }),
    );
}

/// Prompt the user for a JSON backup or third-party blocklist export (Cold
/// Turkey `.ctb` or LeechBlock `LeechBlockOptions.txt`), confirm Merge vs
/// Replace mode, and import it through the daemon.
pub fn import_dialog(ctx: &Rc<Ctx>) {
    let dialog = gtk::FileDialog::builder()
        .title("Import Configuration")
        .modal(true)
        .filters(&import_filters())
        .build();
    dialog.open(
        Some(&ctx.window.clone()),
        gio::Cancellable::NONE,
        with!([ctx], move |res| {
            let Ok(file) = res else { return };
            let ctx = ctx.clone();
            glib::spawn_future_local(async move {
                match load_import_file_async(&file, MAX_IPC_FRAME).await {
                    Ok(loaded) => confirm_import(&ctx, loaded.bundle, loaded.competitor),
                    Err(BackupLoadError::Cancelled) => {}
                    Err(BackupLoadError::Message(msg)) => ctx.toast_error(&msg),
                }
            });
        }),
    );
}

fn format_competitor_confirm_body(blocks_len: usize, summary: &CompetitorSummary) -> String {
    let blocks_str = plural(blocks_len, "block", "blocks");
    let details = competitor_summary_clauses(summary, "website", "websites");
    format!(
        "Detected {} export: {blocks_str} ({}).\n\n\
         Merge adds new blocks and updates matching ones while keeping existing blocks. \
         Replace All removes existing blocks first (refused while any block is locked or frozen).",
        summary.format.label(),
        details.join(", ")
    )
}

fn confirm_import(ctx: &Rc<Ctx>, bundle: ExportBundle, competitor: Option<CompetitorSummary>) {
    let blocks_str = plural(bundle.blocks.len(), "block", "blocks");
    let stats_days = bundle.stats.as_ref().map(|s| s.len()).unwrap_or(0);
    let body = if let Some(summary) = competitor {
        format_competitor_confirm_body(bundle.blocks.len(), &summary)
    } else if stats_days > 0 {
        format!(
            "This backup contains {blocks_str}, global settings, and {} of statistics.\n\n\
             Merge adds new blocks and updates matching ones while keeping existing blocks. \
             Replace All removes existing blocks first (refused while any block is locked or frozen).",
            plural(stats_days, "day", "days")
        )
    } else {
        format!(
            "This backup contains {blocks_str} and global settings.\n\n\
             Merge adds new blocks and updates matching ones while keeping existing blocks. \
             Replace All removes existing blocks first (refused while any block is locked or frozen)."
        )
    };

    let dialog = adw::AlertDialog::new(Some("Import configuration?"), Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("replace", "Replace All");
    dialog.add_response("merge", "Merge");
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("merge", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("merge"));
    dialog.set_close_response("cancel");

    let stats_check = if stats_days > 0 {
        let cb = gtk::CheckButton::builder()
            .label(format!(
                "Also import statistics ({})",
                plural(stats_days, "day", "days")
            ))
            .active(true)
            .build();
        dialog.set_extra_child(Some(&cb));
        Some(cb)
    } else {
        None
    };

    let ctx_cb = ctx.clone();
    let bundle = Rc::new(std::cell::RefCell::new(Some(bundle)));
    dialog.connect_response(None, move |_, resp| {
        let mode = match resp {
            "merge" => ImportMode::Merge,
            "replace" => ImportMode::Replace,
            _ => return,
        };
        let Some(bundle) = bundle.borrow_mut().take() else {
            return;
        };
        let import_stats = stats_check.as_ref().is_some_and(|cb| cb.is_active());
        let ctx2 = ctx_cb.clone();
        ctx_cb.act(
            move |c| c.import_config(bundle, mode, import_stats),
            move |res| {
                let Some(report) = res else { return };
                if import_stats {
                    gtk::glib::spawn_future_local(ctx2.store.refresh_stats());
                }
                ctx2.toast(&format_report_toast(&report));
                if !report.warnings.is_empty() {
                    let warn_dialog = adw::AlertDialog::new(
                        Some("Import completed with warnings"),
                        Some(&report.warnings.join("\n\n")),
                    );
                    warn_dialog.add_response("ok", "OK");
                    warn_dialog.set_default_response(Some("ok"));
                    warn_dialog.set_close_response("ok");
                    warn_dialog.present(Some(&ctx2.window));
                }
            },
        );
    });
    dialog.present(Some(&ctx.window));
}

#[cfg(test)]
mod tests;
