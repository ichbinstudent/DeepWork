//! Export and import dialogs for versioned JSON configuration backups.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists::{self, CompetitorFormat};
use deepwork_core::protocol::{ExportBundle, ImportMode, ImportReport, MAX_IPC_FRAME};
use gtk::gio;

use crate::util::plural;
use crate::window::Ctx;

#[derive(Debug, Clone, Copy)]
struct CompetitorSummary {
    format: CompetitorFormat,
    imported_domains: usize,
    imported_exceptions: usize,
    skipped_rules: usize,
}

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
    let mut parts = Vec::new();
    if report.blocks_added > 0 {
        parts.push(format!("{} added", report.blocks_added));
    }
    if report.blocks_updated > 0 {
        parts.push(format!("{} updated", report.blocks_updated));
    }
    if report.blocks_skipped > 0 {
        parts.push(format!("{} unchanged", report.blocks_skipped));
    }
    if report.stats_days_merged > 0 {
        parts.push(plural(report.stats_days_merged, "stats day", "stats days"));
    }
    if parts.is_empty() {
        "Configuration imported".into()
    } else {
        format!("Imported: {}", parts.join(", "))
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
    let ctx = ctx.clone();
    dialog.save(
        Some(&ctx.window.clone()),
        gio::Cancellable::NONE,
        move |res| {
            let Ok(file) = res else { return };
            let ctx2 = ctx.clone();
            ctx.act(
                move |c| c.export_config(include_stats),
                move |bundle| {
                    let Some(bundle) = bundle else { return };
                    let bytes = match serde_json::to_vec_pretty(&bundle) {
                        Ok(mut b) => {
                            b.push(b'\n');
                            b
                        }
                        Err(e) => {
                            ctx2.toast_error(&format!("Couldn't format backup JSON: {e}"));
                            return;
                        }
                    };
                    if let Err(e) = file.replace_contents(
                        &bytes,
                        None,
                        false,
                        gio::FileCreateFlags::REPLACE_DESTINATION,
                        gio::Cancellable::NONE,
                    ) {
                        ctx2.toast_error(&format!("Couldn't save backup: {e}"));
                        return;
                    }
                    let name = file
                        .basename()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "backup.json".into());
                    let blocks_str = plural(bundle.blocks.len(), "block", "blocks");
                    let msg = if let Some(stats) = &bundle.stats {
                        format!(
                            "Exported {blocks_str} and {} of statistics to {name}",
                            plural(stats.len(), "day", "days")
                        )
                    } else {
                        format!("Exported {blocks_str} to {name}")
                    };
                    ctx2.toast(&msg);
                },
            );
        },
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
    let ctx = ctx.clone();
    dialog.open(
        Some(&ctx.window.clone()),
        gio::Cancellable::NONE,
        move |res| {
            let Ok(file) = res else { return };
            let bytes = match file.load_contents(gio::Cancellable::NONE) {
                Ok((bytes, _)) => bytes,
                Err(e) => {
                    ctx.toast_error(&format!("Couldn't read backup file: {e}"));
                    return;
                }
            };
            if bytes.len() > MAX_IPC_FRAME {
                ctx.toast_error(&format!(
                    "Backup file exceeds the {} MiB transfer limit",
                    MAX_IPC_FRAME >> 20
                ));
                return;
            }
            let (bundle, competitor) = match serde_json::from_slice::<ExportBundle>(&bytes) {
                Ok(b) => (b, None),
                Err(json_err) => match lists::parse_competitor_import(&bytes) {
                    Ok(comp) => (
                        comp.bundle,
                        Some(CompetitorSummary {
                            format: comp.format,
                            imported_domains: comp.imported_domains,
                            imported_exceptions: comp.imported_exceptions,
                            skipped_rules: comp.skipped_rules,
                        }),
                    ),
                    Err(comp_err) => {
                        if std::str::from_utf8(&bytes)
                            .is_ok_and(|s| s.contains("\"format_version\""))
                        {
                            ctx.toast_error(&format!("Invalid backup JSON: {json_err}"));
                        } else {
                            ctx.toast_error(&comp_err);
                        }
                        return;
                    }
                },
            };
            confirm_import(&ctx, bundle, competitor);
        },
    );
}

fn format_competitor_confirm_body(blocks_len: usize, summary: &CompetitorSummary) -> String {
    let blocks_str = plural(blocks_len, "block", "blocks");
    let mut details = vec![plural(summary.imported_domains, "website", "websites")];
    if summary.imported_exceptions > 0 {
        details.push(plural(
            summary.imported_exceptions,
            "exception",
            "exceptions",
        ));
    }
    if summary.skipped_rules > 0 {
        details.push(format!(
            "{} skipped",
            plural(
                summary.skipped_rules,
                "unsupported rule",
                "unsupported rules"
            )
        ));
    }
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
                    ctx2.store.refresh_stats();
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
