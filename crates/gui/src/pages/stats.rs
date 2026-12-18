//! "Statistics" page.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::DAY_NAMES;
use deepwork_core::model::{DAY, today_key};
use deepwork_core::protocol::Stats;

use crate::a11y;
use crate::backup;
use crate::util::{
    icon_button_labeled, plural, rebuild_listbox, set_row_key, short_duration, signature,
};
use crate::widgets::a11y as widget_a11y;
use crate::widgets::chart::{Bar, BarChart};
use crate::window::Ctx;

struct Tile {
    value: gtk::Label,
}

fn tile(label: &str) -> (gtk::Box, Tile) {
    let (b, value) = a11y::stat_tile(label);
    (b, Tile { value })
}

fn day_key(offset: i64, now: f64) -> String {
    today_key(now - offset as f64 * DAY)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FocusTableRow {
    pub day_label: String,
    pub date_key: String,
    pub duration: String,
}

/// Build the 14 daily focus rows matching the 14-day bar chart order
/// (oldest day first, ending with "Today").
pub(crate) fn build_focus_table_rows(stats: &Stats, now: f64) -> Vec<FocusTableRow> {
    (0..14)
        .rev()
        .map(|i| {
            let ts = now - i as f64 * DAY;
            let key = today_key(ts);
            let wd = deepwork_core::model::minute_of_week(ts) as usize / 1440;
            let focus_seconds = stats.get(&key).map(|d| d.focus_seconds).unwrap_or(0.0);
            FocusTableRow {
                day_label: if i == 0 {
                    "Today".into()
                } else {
                    DAY_NAMES[wd.min(6)].into()
                },
                date_key: key,
                duration: short_duration(focus_seconds),
            }
        })
        .collect()
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let refresh = icon_button_labeled("view-refresh-symbolic", "Refresh", "Refresh statistics");
    let export_json = icon_button_labeled(
        "document-save-symbolic",
        "Export JSON",
        "Export statistics and configuration as JSON",
    );
    {
        let ctx = ctx.clone();
        export_json.connect_clicked(move |_| {
            backup::export_dialog(&ctx, true, "deepwork-stats-backup.json");
        });
    }
    header.pack_end(&refresh);
    header.pack_end(&export_json);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    // Four tiles in a row; two rows of two when the window is narrow.
    let tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let (t1, today) = tile("FOCUSED TODAY");
    let (t2, week) = tile("LAST 7 DAYS");
    let (t3, streak) = tile("DAY STREAK");
    let (t4, blocked) = tile("STOPPED THIS WEEK");
    for pair in [[t1, t2], [t3, t4]] {
        let row = gtk::Box::builder().spacing(12).homogeneous(true).build();
        for t in pair {
            row.append(&t);
        }
        tiles.append(&row);
    }
    ctx.narrow.add_setter(
        &tiles,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    content.append(&tiles);

    let chart = BarChart::new();
    let chart_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    chart_card.add_css_class("chart-card");
    let chart_heading = a11y::heading_label("Focus time, last 14 days", 2, "heading");
    chart_heading.set_xalign(0.0);
    a11y::label_container(&chart_card, gtk::AccessibleRole::Group, &chart_heading);
    widget_a11y::set_labelled_by(&chart.area, &[chart_heading.upcast_ref()]);
    chart_card.append(&chart_heading);
    chart_card.append(&chart.area);

    let table_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .margin_top(8)
        .build();
    table_list.add_css_class("boxed-list");
    widget_a11y::set_label(&table_list, "Daily focus time, last 14 days");
    let table_expander = gtk::Expander::builder()
        .label("Daily focus data (14 days)")
        .expanded(false)
        .child(&table_list)
        .build();
    widget_a11y::set_details(&chart.area, &[table_expander.upcast_ref()]);
    chart_card.append(&table_expander);
    content.append(&chart_card);

    let top = adw::PreferencesGroup::builder()
        .title("Most blocked apps")
        .description("Times an app was closed in the last 30 days")
        .build();
    let top_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    top_list.add_css_class("boxed-list");
    top.add(&top_list);
    content.append(&top);

    let sig = Rc::new(RefCell::new(String::new()));
    let update = {
        let ctx = ctx.clone();
        let refresh = refresh.clone();
        move || {
            let stats: Stats = ctx.store.stats();
            let s = signature(&stats);
            if *sig.borrow() == s {
                return;
            }
            *sig.borrow_mut() = s;
            let now = deepwork_core::now();
            let get = |k: &str| stats.get(k).cloned().unwrap_or_default();

            today
                .value
                .set_label(&short_duration(get(&day_key(0, now)).focus_seconds));
            let last7: Vec<_> = (0..7).map(|i| get(&day_key(i, now))).collect();
            week.value
                .set_label(&short_duration(last7.iter().map(|d| d.focus_seconds).sum()));
            blocked.value.set_label(
                &last7
                    .iter()
                    .map(|d| d.blocked_apps)
                    .sum::<u32>()
                    .to_string(),
            );
            // Streak: consecutive days with at least 10 minutes of focus (today counts if reached).
            let mut n = 0;
            for i in 0..365 {
                let f = get(&day_key(i, now)).focus_seconds;
                if f >= 600.0 {
                    n += 1;
                } else if i > 0 {
                    break;
                }
            }
            streak.value.set_label(&n.to_string());

            let bars = (0..14)
                .rev()
                .map(|i| {
                    let ts = now - i as f64 * DAY;
                    let wd = deepwork_core::model::minute_of_week(ts) as usize / 1440;
                    Bar {
                        label: if i == 0 {
                            "Today".into()
                        } else {
                            DAY_NAMES[wd.min(6)].into()
                        },
                        value: get(&day_key(i, now)).focus_seconds / 3600.0,
                        highlight: i == 0,
                    }
                })
                .collect();
            chart.set(bars);

            rebuild_listbox(
                &table_list,
                &[table_expander.upcast_ref(), refresh.upcast_ref()],
                |list| {
                    for row_data in build_focus_table_rows(&stats, now) {
                        let row = adw::ActionRow::builder()
                            .title(gtk::glib::markup_escape_text(&row_data.day_label).as_str())
                            .subtitle(gtk::glib::markup_escape_text(&row_data.date_key).as_str())
                            .build();
                        set_row_key(&row, &row_data.date_key);
                        let duration = gtk::Label::builder()
                            .label(&row_data.duration)
                            .valign(gtk::Align::Center)
                            .css_classes(["numeric", "dim-label"])
                            .build();
                        row.add_suffix(&duration);
                        list.append(&row);
                    }
                },
            );

            let mut apps: BTreeMap<String, u32> = BTreeMap::new();
            for i in 0..30 {
                for (app, n) in get(&day_key(i, now)).apps {
                    *apps.entry(app).or_default() += n;
                }
            }
            let mut apps: Vec<_> = apps.into_iter().collect();
            apps.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            rebuild_listbox(&top_list, &[refresh.upcast_ref()], |list| {
                for (app, n) in apps.iter().take(8) {
                    let row = adw::ActionRow::builder()
                        .title(gtk::glib::markup_escape_text(app).as_str())
                        .build();
                    set_row_key(&row, app);
                    row.add_suffix(&a11y::labeled_pill(
                        &n.to_string(),
                        "",
                        &format!("Blocked {}", plural(*n as usize, "time", "times")),
                    ));
                    list.append(&row);
                }
                top.set_visible(!apps.is_empty());
            });
        }
    };
    update();
    ctx.store.subscribe_ui(update);
    {
        let ctx = ctx.clone();
        refresh.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx2 = ctx.clone();
            ctx.store.refresh_stats_then(move || {
                btn.set_sensitive(true);
                ctx2.announce(
                    "Statistics refreshed.",
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            });
        });
    }

    crate::pages::page_shell(&content, &header).upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deepwork_core::protocol::DayStats;

    // 2026-12-16T12:00:00Z (Wednesday)
    const SAMPLE_NOW: f64 = 1_797_422_400.0;

    fn day_with_focus(secs: f64) -> DayStats {
        DayStats {
            focus_seconds: secs,
            ..Default::default()
        }
    }

    #[test]
    fn focus_table_rows_for_empty_stats() {
        let stats = Stats::new();
        let rows = build_focus_table_rows(&stats, SAMPLE_NOW);
        assert_eq!(rows.len(), 14);
        assert_eq!(rows.last().unwrap().day_label, "Today");
        assert!(rows.iter().all(|r| r.duration == "0m"));
        assert!(rows.iter().all(|r| !r.date_key.is_empty()));
    }

    #[test]
    fn focus_table_rows_for_partial_stats() {
        let mut stats = Stats::new();
        stats.insert(day_key(0, SAMPLE_NOW), day_with_focus(5400.0)); // 1h 30m
        stats.insert(day_key(3, SAMPLE_NOW), day_with_focus(2700.0)); // 45m

        let rows = build_focus_table_rows(&stats, SAMPLE_NOW);
        assert_eq!(rows.len(), 14);
        assert_eq!(rows[13].day_label, "Today");
        assert_eq!(rows[13].date_key, day_key(0, SAMPLE_NOW));
        assert_eq!(rows[13].duration, "1h 30m");
        assert_eq!(rows[10].date_key, day_key(3, SAMPLE_NOW));
        assert_eq!(rows[10].duration, "45m");
        assert_eq!(rows[0].duration, "0m");
    }

    #[test]
    fn focus_table_rows_for_full_14_day_stats() {
        let mut stats = Stats::new();
        for i in 0..14 {
            stats.insert(
                day_key(i, SAMPLE_NOW),
                day_with_focus((i as f64 + 1.0) * 600.0),
            );
        }

        let rows = build_focus_table_rows(&stats, SAMPLE_NOW);
        assert_eq!(rows.len(), 14);
        // Oldest day (offset 13) had 14 * 600s = 8400s = 2h 20m.
        assert_eq!(rows[0].date_key, day_key(13, SAMPLE_NOW));
        assert_eq!(rows[0].duration, "2h 20m");
        // Today (offset 0) had 1 * 600s = 10m.
        assert_eq!(rows[13].day_label, "Today");
        assert_eq!(rows[13].date_key, day_key(0, SAMPLE_NOW));
        assert_eq!(rows[13].duration, "10m");
    }
}
