//! CSV and JSON export of the Statistics page.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client};
use deepwork_core::model::{format_local_timestamp, today_key};
use deepwork_core::protocol::{SessionRecord, Stats};
use gtk::{gio, glib};

use super::Filter;
use crate::util::{
    log_and_format_export_dialog_error, log_and_format_file_save_error,
    log_and_format_json_serialize_error, present_alert_dialog_with_focus, write_file_bytes_async,
};
use crate::window::Ctx;

/// What to write into the file.
#[derive(Clone, Default)]
pub(super) struct Export {
    /// Sessions, not daily statistics.
    pub sessions: bool,
    /// JSON, not CSV.
    pub json: bool,
    pub filter: Filter,
    /// The days of a CSV file with daily statistics. `None`: all there are.
    pub dates: Option<Vec<String>>,
}

/// Lines of a CSV file (RFC 4180). A quote in front keeps spreadsheets from
/// running text as a formula.
fn csv<const N: usize>(header: &str, rows: impl IntoIterator<Item = [String; N]>) -> String {
    let field = |text: String| {
        let formula = text
            .trim_start_matches(['\t', '\r', '\n', ' '])
            .starts_with(['=', '+', '-', '@']);
        let text = if formula { format!("'{text}") } else { text };
        if text.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text
        }
    };
    let rows = rows.into_iter().map(|row| row.map(field).join(","));
    std::iter::once(header.to_string())
        .chain(rows)
        .map(|line| line + "\r\n")
        .collect()
}

pub(super) fn daily_csv(stats: &Stats, dates: Option<&[String]>) -> String {
    let dates = dates.map_or_else(|| stats.keys().cloned().collect(), <[_]>::to_vec);
    let header = "date,focus_seconds,focus_minutes,blocked_apps,blocked_websites";
    csv(
        header,
        dates.into_iter().map(|date| {
            let day = stats.get(&date).cloned().unwrap_or_default();
            let (seconds, minutes) = (day.focus_seconds, day.focus_seconds / 60.0);
            let blocked = [day.blocked_apps, day.blocked_websites].map(|n| n.to_string());
            let [apps, websites] = blocked;
            [
                date,
                format!("{seconds:.1}"),
                format!("{minutes:.2}"),
                apps,
                websites,
            ]
        }),
    )
}

pub(super) fn sessions_csv(sessions: &[SessionRecord]) -> String {
    let header =
        "id,block_id,block_name,trigger,start_time,end_time,focus_seconds,blocked_count,note";
    let time = |ts| format_local_timestamp(ts, "%Y-%m-%d %H:%M:%S");
    csv(
        header,
        sessions.iter().cloned().map(|s| {
            [
                s.id,
                s.block_id,
                s.block_name,
                serde_json::json!(s.trigger)
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                time(s.start_ts),
                s.end_ts.map(time).unwrap_or_default(),
                format!("{:.1}", s.focus_seconds),
                s.blocked_count.to_string(),
                s.note,
            ]
        }),
    )
}

impl Export {
    /// The text of the file.
    pub(super) fn text(self, client: &Client) -> client::Result<serde_json::Result<String>> {
        let filter = self.filter;
        if !self.sessions {
            let stats =
                client.stats_filtered(400, filter.start_date, filter.end_date, filter.block_id)?;
            return Ok(if self.json {
                serde_json::to_string_pretty(&stats)
            } else {
                Ok(daily_csv(&stats, self.dates.as_deref()))
            });
        }
        let mut sessions = vec![];
        loop {
            let page = filter.clone().sessions(client, sessions.len(), 200)?;
            let done = !page.has_more || page.sessions.is_empty();
            sessions.extend(page.sessions);
            if done || sessions.len() >= 1_000 {
                break;
            }
        }
        Ok(if self.json {
            serde_json::to_string_pretty(&sessions)
        } else {
            Ok(sessions_csv(&sessions))
        })
    }

    pub(super) fn file_name(&self) -> String {
        let what = if self.sessions { "sessions" } else { "stats" };
        let ending = if self.json { "json" } else { "csv" };
        format!(
            "deepwork-{what}-{}.{ending}",
            today_key(deepwork_core::now())
        )
    }

    /// The kind of file to save, for the dialog: name, MIME type and pattern.
    pub(super) fn file_type(&self) -> [&'static str; 3] {
        if self.json {
            ["JSON files", "application/json", "*.json"]
        } else {
            ["CSV files", "text/csv", "*.csv"]
        }
    }

    async fn save(self, ctx: Rc<Ctx>) {
        let [name, mime_type, pattern] = self.file_type();
        let own = gtk::FileFilter::new();
        own.set_name(Some(name));
        own.add_mime_type(mime_type);
        own.add_pattern(pattern);
        let all = gtk::FileFilter::new();
        all.set_name(Some("All files"));
        all.add_pattern("*");
        let filters = gio::ListStore::from_iter([own, all]);
        let file_name = self.file_name();
        let dialog = gtk::FileDialog::builder()
            .title("Export Statistics")
            .initial_name(&file_name)
            .modal(true)
            .filters(&filters)
            .build();
        let file = match dialog.save_future(Some(&ctx.window)).await {
            Ok(file) => file,
            Err(e) if e.matches(gtk::DialogError::Dismissed) => return,
            Err(e) => return ctx.toast_error(&log_and_format_export_dialog_error(&e)),
        };
        let failure = if self.sessions {
            "Couldn't load session history for export."
        } else {
            "Couldn't load statistics for export."
        };
        let text = match ctx.store.call(move |client| self.text(client)).await {
            Ok(Ok(text)) => text,
            Ok(Err(e)) => return ctx.toast_error(&log_and_format_json_serialize_error(&e)),
            Err(e) => return ctx.toast_failure(failure, &e),
        };
        if let Err(e) = write_file_bytes_async(&file, text.into_bytes()).await {
            return ctx.toast_error(&log_and_format_file_save_error(&e));
        }
        let name = file
            .basename()
            .map_or(file_name, |name| name.to_string_lossy().into_owned());
        ctx.toast(&format!("Exported statistics to {name}"));
    }
}

/// Let the user choose what to export: the kind of data, the format, and
/// whether only what the page shows.
pub(super) fn show_dialog(
    ctx: &Rc<Ctx>,
    filter: Filter,
    dates: Vec<String>,
    fallback: &gtk::Button,
) {
    let dialog = adw::AlertDialog::builder()
        .heading("Export Statistics")
        .body("Choose what to export and the file format.")
        .default_response("export")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("export", "Export…")]);
    dialog.set_response_appearance("export", adw::ResponseAppearance::Suggested);
    let group = adw::PreferencesGroup::new();
    let [data, format, scope] = [
        ("Data", ["Daily statistics", "Session history"]),
        ("Format", ["CSV (spreadsheet)", "JSON"]),
        ("Scope", ["Current filter", "All history (up to 400 days)"]),
    ]
    .map(|(title, choices)| {
        let row = adw::ComboRow::builder()
            .title(title)
            .model(&gtk::StringList::new(&choices))
            .build();
        group.add(&row);
        row
    });
    dialog.set_extra_child(Some(&group));
    let respond = with!([ctx], move |response: &str| {
        if response == "export" {
            let mut export = Export {
                sessions: data.selected() == 1,
                json: format.selected() == 1,
                ..Default::default()
            };
            if scope.selected() == 0 {
                (export.filter, export.dates) = (filter.clone(), Some(dates.clone()));
            }
            glib::spawn_future_local(export.save(ctx.clone()));
        }
    });
    present_alert_dialog_with_focus(&dialog, &ctx.window, &widgets![fallback], respond);
}
