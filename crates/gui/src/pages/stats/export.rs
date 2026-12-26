//! CSV and JSON export of the Statistics page.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client};
use deepwork_core::model::{format_local_timestamp, today_key};
use deepwork_core::protocol::Stats;
use deepwork_core::sync::JointSession;

use super::Filter;
use crate::sync::Everyone;
use crate::util::{
    answer, file_dialog, file_name, log_and_format_export_dialog_error,
    log_and_format_file_save_error, log_and_format_json_serialize_error, spawn, write_file,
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
    /// The computers that `filter` is about.
    pub everyone: Everyone,
    /// The days of a CSV file with daily statistics. `None`: all there are.
    pub dates: Option<Vec<String>>,
}

/// Lines of a CSV file (RFC 4180). A quote in front keeps spreadsheets from
/// running text as a formula.
fn csv<R: IntoIterator<Item = String>>(header: &str, rows: impl IntoIterator<Item = R>) -> String {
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
    let line = |row: R| row.into_iter().map(field).collect::<Vec<_>>().join(",");
    let rows = rows.into_iter().map(line);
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

pub(super) fn sessions_csv(sessions: &[JointSession]) -> String {
    let mut header =
        "id,block_id,block_name,trigger,start_time,end_time,focus_seconds,blocked_count,note"
            .to_string();
    let has_others = sessions.iter().any(|joint| !joint.computers.is_empty());
    if has_others {
        header += ",computers";
    }
    let time = |ts| format_local_timestamp(ts, "%Y-%m-%d %H:%M:%S");
    csv(
        &header,
        sessions.iter().cloned().map(|joint| {
            let s = joint.session;
            let trigger = serde_json::json!(s.trigger);
            let fields = [
                s.id,
                s.block_id,
                s.block_name,
                trigger.as_str().unwrap_or_default().into(),
                time(s.start_ts),
                s.end_ts.map(time).unwrap_or_default(),
                format!("{:.1}", s.focus_seconds),
                s.blocked_count.to_string(),
                s.note,
            ];
            let computers = has_others.then(|| joint.computers.join("; "));
            fields.into_iter().chain(computers)
        }),
    )
}

impl Export {
    /// The text of the file.
    pub(super) fn text(self, client: &Client) -> client::Result<serde_json::Result<String>> {
        let filter = self.filter;
        if !self.sessions {
            let stats = filter.stats(client, &self.everyone)?;
            return Ok(if self.json {
                serde_json::to_string_pretty(&stats)
            } else {
                Ok(daily_csv(&stats, self.dates.as_deref()))
            });
        }
        let sessions = filter.all_sessions(client, &self.everyone)?;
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
        let dialog = file_dialog("Export Statistics", name, &[mime_type, pattern]);
        dialog.set_initial_name(Some(&self.file_name()));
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
        match write_file(&file, text.into()).await {
            Ok(()) => ctx.toast(&format!("Exported statistics to {}", file_name(&file))),
            Err(e) => ctx.toast_error(&log_and_format_file_save_error(&e)),
        }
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
    let answer = answer(&dialog, &ctx.window, &widgets![fallback]);
    let ctx = ctx.clone();
    spawn(async move {
        if answer.await == "export" {
            let mut export = Export {
                sessions: data.selected() == 1,
                json: format.selected() == 1,
                everyone: ctx.sync.everyone(),
                ..Default::default()
            };
            if scope.selected() == 0 {
                (export.filter, export.dates) = (filter, Some(dates));
            } else {
                export.filter.whose = filter.whose;
            }
            export.save(ctx).await;
        }
    });
}
