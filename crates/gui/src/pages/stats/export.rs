//! CSV and JSON export formatting and dialog for the Statistics page.

use std::borrow::Cow;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{format_local_timestamp, today_key};
use deepwork_core::protocol::{SessionRecord, SessionTrigger, Stats};
use gtk::{gio, glib};

use crate::util::{present_alert_dialog_with_focus, write_file_bytes_async};
use crate::window::Ctx;

/// Context describing the user's current active filter on the Statistics page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExportFilterContext {
    pub block_id: Option<String>,
    pub start_date: String,
    pub end_date: String,
    pub dates: Vec<String>,
    pub query: Option<String>,
}

/// Neutralize spreadsheet formula injection (`=`, `+`, `-`, `@`) by prefixing
/// with a single quote (`'`) per OWASP CSV injection guidance.
pub(crate) fn neutralize_csv_formula(value: &str) -> Cow<'_, str> {
    let trimmed = value.trim_start_matches(['\t', '\r', '\n', ' ']);
    if trimmed.starts_with(['=', '+', '-', '@']) {
        Cow::Owned(format!("'{value}"))
    } else {
        Cow::Borrowed(value)
    }
}

/// Escape a single CSV field according to RFC 4180.
pub(crate) fn csv_escape_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for ch in value.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        value.to_string()
    }
}

fn push_csv_row(out: &mut String, fields: &[&str]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&csv_escape_field(field));
    }
    out.push_str("\r\n");
}

/// Format daily statistics as RFC 4180 CSV, neutralizing formula injection on
/// string cells.
pub(crate) fn format_daily_stats_csv(stats: &Stats, dates: Option<&[String]>) -> String {
    let mut out = String::new();
    push_csv_row(
        &mut out,
        &[
            "date",
            "focus_seconds",
            "focus_minutes",
            "blocked_apps",
            "blocked_websites",
        ],
    );
    let keys: Vec<&str> = match dates {
        Some(list) => list.iter().map(String::as_str).collect(),
        None => stats.keys().map(String::as_str).collect(),
    };
    for date in keys {
        let day = stats.get(date);
        let focus_seconds = day.map(|d| d.focus_seconds).unwrap_or(0.0);
        let focus_minutes = focus_seconds / 60.0;
        let blocked_apps = day.map(|d| d.blocked_apps).unwrap_or(0);
        let blocked_websites = day.map(|d| d.blocked_websites).unwrap_or(0);
        let safe_date = neutralize_csv_formula(date);
        let fs = format!("{focus_seconds:.1}");
        let fm = format!("{focus_minutes:.2}");
        let ba = blocked_apps.to_string();
        let bw = blocked_websites.to_string();
        push_csv_row(&mut out, &[safe_date.as_ref(), &fs, &fm, &ba, &bw]);
    }
    out
}

fn trigger_csv_str(trigger: SessionTrigger) -> &'static str {
    match trigger {
        SessionTrigger::Manual => "manual",
        SessionTrigger::Scheduled => "scheduled",
        SessionTrigger::UsageLimit => "usage_limit",
        SessionTrigger::Freeze => "freeze",
        SessionTrigger::Unknown => "unknown",
    }
}

fn format_iso_local(ts: f64) -> String {
    format_local_timestamp(ts, "%Y-%m-%d %H:%M:%S")
}

/// Format session history records as RFC 4180 CSV, neutralizing formula
/// injection on all string columns.
pub(crate) fn format_sessions_csv(sessions: &[SessionRecord]) -> String {
    let mut out = String::new();
    push_csv_row(
        &mut out,
        &[
            "id",
            "block_id",
            "block_name",
            "trigger",
            "start_time",
            "end_time",
            "focus_seconds",
            "blocked_count",
            "note",
        ],
    );
    for s in sessions {
        let safe_id = neutralize_csv_formula(&s.id);
        let safe_block_id = neutralize_csv_formula(&s.block_id);
        let safe_name = neutralize_csv_formula(&s.block_name);
        let safe_note = neutralize_csv_formula(&s.note);
        let start = format_iso_local(s.start_ts);
        let end = s.end_ts.map(format_iso_local).unwrap_or_default();
        let focus = format!("{:.1}", s.focus_seconds);
        let blocked = s.blocked_count.to_string();
        push_csv_row(
            &mut out,
            &[
                safe_id.as_ref(),
                safe_block_id.as_ref(),
                safe_name.as_ref(),
                trigger_csv_str(s.trigger),
                &start,
                &end,
                &focus,
                &blocked,
                safe_note.as_ref(),
            ],
        );
    }
    out
}

/// Format session history records as pretty-printed JSON.
pub(crate) fn format_sessions_json(
    sessions: &[SessionRecord],
) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(sessions)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportDataKind {
    DailyStats,
    SessionHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportFormat {
    Csv,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportScope {
    CurrentFilter,
    AllHistory,
}

#[derive(Debug, Clone)]
struct ExportRequest {
    data: ExportDataKind,
    format: ExportFormat,
    scope: ExportScope,
    filter: ExportFilterContext,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExportDialogMetadata {
    pub filter_name: &'static str,
    pub mime_type: &'static str,
    pub pattern: &'static str,
    pub default_name: String,
}

pub(super) fn export_dialog_metadata(
    data: ExportDataKind,
    format: ExportFormat,
    today: &str,
) -> ExportDialogMetadata {
    let (filter_name, mime_type, pattern, ext) = match format {
        ExportFormat::Csv => ("CSV files", "text/csv", "*.csv", "csv"),
        ExportFormat::Json => ("JSON files", "application/json", "*.json", "json"),
    };
    let prefix = match data {
        ExportDataKind::DailyStats => "deepwork-stats",
        ExportDataKind::SessionHistory => "deepwork-sessions",
    };
    ExportDialogMetadata {
        filter_name,
        mime_type,
        pattern,
        default_name: format!("{prefix}-{today}.{ext}"),
    }
}

fn build_file_dialog(
    data: ExportDataKind,
    format: ExportFormat,
    today: &str,
) -> (gtk::FileDialog, String) {
    let meta = export_dialog_metadata(data, format, today);
    let primary_filter = gtk::FileFilter::new();
    primary_filter.set_name(Some(meta.filter_name));
    primary_filter.add_mime_type(meta.mime_type);
    primary_filter.add_pattern(meta.pattern);

    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");

    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&primary_filter);
    filters.append(&all);

    let dialog = gtk::FileDialog::builder()
        .title("Export Statistics")
        .initial_name(&meta.default_name)
        .modal(true)
        .filters(&filters)
        .build();
    (dialog, meta.default_name)
}

/// Present the Export Statistics dialog letting the user choose data type,
/// format (CSV or JSON), and scope (current filter or all history).
pub(super) fn show_export_dialog(
    ctx: &Rc<Ctx>,
    filter: ExportFilterContext,
    fallback_focus: &gtk::Widget,
) {
    let dialog = adw::AlertDialog::builder()
        .heading("Export Statistics")
        .body("Choose what to export and the file format.")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("export", "Export…");
    dialog.set_response_appearance("export", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("export"));
    dialog.set_close_response("cancel");

    let group = adw::PreferencesGroup::new();

    let data_model = gtk::StringList::new(&["Daily statistics", "Session history"]);
    let data_row = adw::ComboRow::builder()
        .title("Data")
        .model(&data_model)
        .selected(0)
        .build();
    group.add(&data_row);

    let format_model = gtk::StringList::new(&["CSV (spreadsheet)", "JSON"]);
    let format_row = adw::ComboRow::builder()
        .title("Format")
        .model(&format_model)
        .selected(0)
        .build();
    group.add(&format_row);

    let scope_model = gtk::StringList::new(&["Current filter", "All history (up to 400 days)"]);
    let scope_row = adw::ComboRow::builder()
        .title("Scope")
        .model(&scope_model)
        .selected(0)
        .build();
    group.add(&scope_row);

    dialog.set_extra_child(Some(&group));

    present_alert_dialog_with_focus(
        &dialog,
        &ctx.window,
        &[fallback_focus],
        with!([ctx], move |response| {
            if response != "export" {
                return;
            }
            let req = ExportRequest {
                data: if data_row.selected() == 0 {
                    ExportDataKind::DailyStats
                } else {
                    ExportDataKind::SessionHistory
                },
                format: if format_row.selected() == 0 {
                    ExportFormat::Csv
                } else {
                    ExportFormat::Json
                },
                scope: if scope_row.selected() == 0 {
                    ExportScope::CurrentFilter
                } else {
                    ExportScope::AllHistory
                },
                filter: filter.clone(),
            };
            open_save_dialog(&ctx, req);
        }),
    );
}

fn open_save_dialog(ctx: &Rc<Ctx>, req: ExportRequest) {
    let today = today_key(deepwork_core::now());
    let (file_dialog, default_name) = build_file_dialog(req.data, req.format, &today);

    let win = ctx.window.clone();
    let ctx = ctx.clone();
    file_dialog.save(Some(&win), gio::Cancellable::NONE, move |res| {
        let file = match res {
            Ok(file) => file,
            Err(e) => {
                if e.matches(gtk::DialogError::Dismissed) {
                    return;
                }
                let msg = crate::util::log_and_format_export_dialog_error(&e);
                ctx.toast_error(&msg);
                return;
            }
        };

        match req.data {
            ExportDataKind::DailyStats => export_daily_stats(&ctx, &req, file, default_name),
            ExportDataKind::SessionHistory => {
                export_session_history(&ctx, &req, file, default_name)
            }
        }
    });
}

fn export_daily_stats(ctx: &Rc<Ctx>, req: &ExportRequest, file: gio::File, default_name: String) {
    let (days, start_date, end_date, block_id, csv_dates) = match req.scope {
        ExportScope::CurrentFilter => (
            400,
            Some(req.filter.start_date.clone()),
            Some(req.filter.end_date.clone()),
            req.filter.block_id.clone(),
            Some(req.filter.dates.clone()),
        ),
        ExportScope::AllHistory => (400, None, None, None, None),
    };
    let format = req.format;
    ctx.store.fetch_stats_filtered(
        days,
        start_date,
        end_date,
        block_id,
        with!([ctx], move |stats_res| {
            let stats = match stats_res {
                Ok(stats) => stats,
                Err(e) => {
                    let msg = format!(
                        "Couldn't load statistics for export. {}",
                        crate::util::log_and_format_client_error(&e)
                    );
                    ctx.toast_error(&msg);
                    return;
                }
            };
            let file = file.clone();
            let default_name = default_name.clone();
            spawn_format_and_write(
                &ctx,
                file,
                default_name,
                with!([csv_dates], move || match format {
                    ExportFormat::Csv => Ok(format_daily_stats_csv(&stats, csv_dates.as_deref())),
                    ExportFormat::Json => super::format_stats_json(&stats),
                }),
            );
        }),
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionExportParams {
    pub block_id: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub query: Option<String>,
}

pub(super) fn session_export_params(
    scope: ExportScope,
    filter: &ExportFilterContext,
) -> SessionExportParams {
    match scope {
        ExportScope::CurrentFilter => SessionExportParams {
            block_id: filter.block_id.clone(),
            start_date: Some(filter.start_date.clone()),
            end_date: Some(filter.end_date.clone()),
            query: filter
                .query
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_string),
        },
        ExportScope::AllHistory => SessionExportParams {
            block_id: None,
            start_date: None,
            end_date: None,
            query: None,
        },
    }
}

struct SessionExportJob {
    ctx: Rc<Ctx>,
    file: gio::File,
    default_name: String,
    format: ExportFormat,
    block_id: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    query: Option<String>,
    acc: Vec<SessionRecord>,
}

fn export_session_history(
    ctx: &Rc<Ctx>,
    req: &ExportRequest,
    file: gio::File,
    default_name: String,
) {
    let params = session_export_params(req.scope, &req.filter);
    fetch_all_sessions_and_write(SessionExportJob {
        ctx: ctx.clone(),
        file,
        default_name,
        format: req.format,
        block_id: params.block_id,
        start_date: params.start_date,
        end_date: params.end_date,
        query: params.query,
        acc: Vec::new(),
    });
}

fn fetch_all_sessions_and_write(mut job: SessionExportJob) {
    let offset = job.acc.len() as u32;
    let store = job.ctx.store.clone();
    let block_id = job.block_id.clone();
    let start_date = job.start_date.clone();
    let end_date = job.end_date.clone();
    let query = job.query.clone();
    store.fetch_session_history(
        200,
        offset,
        block_id,
        start_date,
        end_date,
        query,
        move |res| match res {
            Ok(page) => {
                let has_more = page.has_more && !page.sessions.is_empty();
                job.acc.extend(page.sessions);
                if has_more && job.acc.len() < 1_000 {
                    fetch_all_sessions_and_write(job);
                } else {
                    let format = job.format;
                    let sessions = job.acc;
                    spawn_format_and_write(&job.ctx, job.file, job.default_name, move || {
                        match format {
                            ExportFormat::Csv => Ok(format_sessions_csv(&sessions)),
                            ExportFormat::Json => format_sessions_json(&sessions),
                        }
                    });
                }
            }
            Err(e) => {
                let msg = format!(
                    "Couldn't load session history for export. {}",
                    crate::util::log_and_format_client_error(&e)
                );
                job.ctx.toast_error(&msg);
            }
        },
    );
}

async fn format_and_write_export_async<F>(
    file: &gio::File,
    default_name: &str,
    format_fn: F,
) -> Result<String, String>
where
    F: FnOnce() -> Result<String, serde_json::Error> + Send + 'static,
{
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send_blocking(format_fn());
    });
    let text = match rx.recv().await {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => return Err(crate::util::log_and_format_json_serialize_error(&e)),
        Err(_) => return Err("Couldn't format statistics for export.".into()),
    };
    match write_file_bytes_async(file, text.into_bytes()).await {
        Ok(()) => {
            let name = file
                .basename()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| default_name.to_string());
            Ok(format!("Exported statistics to {name}"))
        }
        Err(e) => Err(crate::util::log_and_format_file_save_error(&e)),
    }
}

fn spawn_format_and_write<F>(ctx: &Rc<Ctx>, file: gio::File, default_name: String, format_fn: F)
where
    F: FnOnce() -> Result<String, serde_json::Error> + Send + 'static,
{
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        match format_and_write_export_async(&file, &default_name, format_fn).await {
            Ok(msg) => ctx.toast(&msg),
            Err(msg) => ctx.toast_error(&msg),
        }
    });
}

#[cfg(test)]
mod tests;
