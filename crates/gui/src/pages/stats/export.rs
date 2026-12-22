//! CSV and JSON export formatting and dialog for the Statistics page.

use std::borrow::Cow;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{format_local_timestamp, today_key};
use deepwork_core::protocol::{SessionRecord, SessionTrigger, Stats};
use gtk::gio;

use crate::window::Ctx;

/// Context describing the user's current active filter on the Statistics page.
#[derive(Debug, Clone)]
pub(super) struct ExportFilterContext {
    pub block_id: Option<String>,
    pub start_date: String,
    pub end_date: String,
    pub dates: Vec<String>,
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

/// Format daily statistics as RFC 4180 CSV.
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
        let fs = format!("{focus_seconds:.1}");
        let fm = format!("{focus_minutes:.2}");
        let ba = blocked_apps.to_string();
        let bw = blocked_websites.to_string();
        push_csv_row(&mut out, &[date, &fs, &fm, &ba, &bw]);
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
/// injection on user-supplied `block_name` and `note` columns.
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
        let safe_name = neutralize_csv_formula(&s.block_name);
        let safe_note = neutralize_csv_formula(&s.note);
        let start = format_iso_local(s.start_ts);
        let end = s.end_ts.map(format_iso_local).unwrap_or_default();
        let focus = format!("{:.1}", s.focus_seconds);
        let blocked = s.blocked_count.to_string();
        push_csv_row(
            &mut out,
            &[
                &s.id,
                &s.block_id,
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
enum ExportDataKind {
    DailyStats,
    SessionHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Csv,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportScope {
    CurrentFilter,
    AllHistory,
}

/// Present the Export Statistics dialog letting the user choose data type,
/// format (CSV or JSON), and scope (current filter or all history).
pub(super) fn show_export_dialog(ctx: &Rc<Ctx>, filter: ExportFilterContext) {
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

    let ctx_c = ctx.clone();
    dialog.connect_response(None, move |_, response| {
        if response != "export" {
            return;
        }
        let data = if data_row.selected() == 0 {
            ExportDataKind::DailyStats
        } else {
            ExportDataKind::SessionHistory
        };
        let format = if format_row.selected() == 0 {
            ExportFormat::Csv
        } else {
            ExportFormat::Json
        };
        let scope = if scope_row.selected() == 0 {
            ExportScope::CurrentFilter
        } else {
            ExportScope::AllHistory
        };
        open_save_dialog(&ctx_c, data, format, scope, filter.clone());
    });

    dialog.present(Some(&ctx.window));
}

fn open_save_dialog(
    ctx: &Rc<Ctx>,
    data: ExportDataKind,
    format: ExportFormat,
    scope: ExportScope,
    filter: ExportFilterContext,
) {
    let primary_filter = gtk::FileFilter::new();
    let (ext, prefix) = match (format, data) {
        (ExportFormat::Csv, ExportDataKind::DailyStats) => {
            primary_filter.set_name(Some("CSV files"));
            primary_filter.add_mime_type("text/csv");
            primary_filter.add_pattern("*.csv");
            ("csv", "deepwork-stats")
        }
        (ExportFormat::Csv, ExportDataKind::SessionHistory) => {
            primary_filter.set_name(Some("CSV files"));
            primary_filter.add_mime_type("text/csv");
            primary_filter.add_pattern("*.csv");
            ("csv", "deepwork-sessions")
        }
        (ExportFormat::Json, ExportDataKind::DailyStats) => {
            primary_filter.set_name(Some("JSON files"));
            primary_filter.add_mime_type("application/json");
            primary_filter.add_pattern("*.json");
            ("json", "deepwork-stats")
        }
        (ExportFormat::Json, ExportDataKind::SessionHistory) => {
            primary_filter.set_name(Some("JSON files"));
            primary_filter.add_mime_type("application/json");
            primary_filter.add_pattern("*.json");
            ("json", "deepwork-sessions")
        }
    };
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&primary_filter);
    filters.append(&all);

    let default_name = format!("{prefix}-{}.{ext}", today_key(deepwork_core::now()));
    let file_dialog = gtk::FileDialog::builder()
        .title("Export Statistics")
        .initial_name(&default_name)
        .modal(true)
        .filters(&filters)
        .build();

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
                ctx.toast(&msg);
                ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                return;
            }
        };

        match data {
            ExportDataKind::DailyStats => {
                let (days, start_date, end_date, block_id, csv_dates) = match scope {
                    ExportScope::CurrentFilter => (
                        400,
                        Some(filter.start_date.clone()),
                        Some(filter.end_date.clone()),
                        filter.block_id.clone(),
                        Some(filter.dates.clone()),
                    ),
                    ExportScope::AllHistory => (400, None, None, None, None),
                };
                let ctx2 = ctx.clone();
                let default_name2 = default_name.clone();
                ctx.store.fetch_stats_filtered(
                    days,
                    start_date,
                    end_date,
                    block_id,
                    move |stats_res| {
                        let stats = match stats_res {
                            Ok(stats) => stats,
                            Err(e) => {
                                let msg = format!(
                                    "Couldn't load statistics for export. {}",
                                    crate::util::log_and_format_client_error(&e)
                                );
                                ctx2.toast(&msg);
                                ctx2.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                                return;
                            }
                        };
                        let payload = match format {
                            ExportFormat::Csv => {
                                Ok(format_daily_stats_csv(&stats, csv_dates.as_deref()))
                            }
                            ExportFormat::Json => super::format_stats_json(&stats),
                        };
                        write_export_payload(&ctx2, &file, &default_name2, payload);
                    },
                );
            }
            ExportDataKind::SessionHistory => {
                let (block_id, start_date, end_date) = match scope {
                    ExportScope::CurrentFilter => (
                        filter.block_id.clone(),
                        Some(filter.start_date.clone()),
                        Some(filter.end_date.clone()),
                    ),
                    ExportScope::AllHistory => (None, None, None),
                };
                fetch_all_sessions_and_write(
                    ctx.clone(),
                    file,
                    default_name.clone(),
                    format,
                    block_id,
                    start_date,
                    end_date,
                    Vec::new(),
                );
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn fetch_all_sessions_and_write(
    ctx: Rc<Ctx>,
    file: gio::File,
    default_name: String,
    format: ExportFormat,
    block_id: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    mut acc: Vec<SessionRecord>,
) {
    let offset = acc.len() as u32;
    let ctx2 = ctx.clone();
    ctx.store.fetch_session_history(
        200,
        offset,
        block_id.clone(),
        start_date.clone(),
        end_date.clone(),
        None,
        move |res| match res {
            Ok(page) => {
                let has_more = page.has_more && !page.sessions.is_empty();
                acc.extend(page.sessions);
                if has_more && acc.len() < 1_000 {
                    fetch_all_sessions_and_write(
                        ctx2,
                        file,
                        default_name,
                        format,
                        block_id,
                        start_date,
                        end_date,
                        acc,
                    );
                } else {
                    let payload = match format {
                        ExportFormat::Csv => Ok(format_sessions_csv(&acc)),
                        ExportFormat::Json => format_sessions_json(&acc),
                    };
                    write_export_payload(&ctx2, &file, &default_name, payload);
                }
            }
            Err(e) => {
                let msg = format!(
                    "Couldn't load session history for export. {}",
                    crate::util::log_and_format_client_error(&e)
                );
                ctx2.toast(&msg);
                ctx2.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
            }
        },
    );
}

fn write_export_payload(
    ctx: &Rc<Ctx>,
    file: &gio::File,
    default_name: &str,
    payload: Result<String, serde_json::Error>,
) {
    let text = match payload {
        Ok(text) => text,
        Err(e) => {
            let msg = crate::util::log_and_format_json_serialize_error(&e);
            ctx.toast(&msg);
            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
            return;
        }
    };
    match file.replace_contents(
        text.as_bytes(),
        None,
        false,
        gio::FileCreateFlags::REPLACE_DESTINATION,
        gio::Cancellable::NONE,
    ) {
        Ok(_) => {
            let name = file
                .basename()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| default_name.to_string());
            let msg = format!("Exported statistics to {name}");
            ctx.toast(&msg);
            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
        }
        Err(e) => {
            let msg = crate::util::log_and_format_file_save_error(&e);
            ctx.toast(&msg);
            ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
        }
    }
}
