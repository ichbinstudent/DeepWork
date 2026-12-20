//! "Statistics" page.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::DAY_NAMES;
use deepwork_core::model::{DAY, today_key};
use deepwork_core::protocol::{Stats, Status};
use gtk::gio;

use crate::a11y;
use crate::apps;
use crate::util::{
    AsyncFocusGuard, icon_button_labeled, plural, rebuild_listbox, set_row_key, short_duration,
};
use crate::widgets::chart::{Bar, BarChart};
use crate::window::Ctx;

const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

struct Tile {
    value: gtk::Label,
}

fn tile(label: &str) -> (gtk::Box, Tile) {
    let (b, value) = a11y::stat_tile(label);
    (b, Tile { value })
}

fn tile_with_subtitle(label: &str, subtitle: &str) -> (gtk::Box, Tile) {
    let (b, value) = a11y::stat_tile_with_subtitle(label, subtitle);
    (b, Tile { value })
}

fn day_key(offset: i64, now: f64) -> String {
    today_key(now - offset as f64 * DAY)
}

/// Format a `"YYYY-MM-DD"` key as a compact calendar date (e.g. `"Dec 5"`).
pub(crate) fn format_compact_date(date_key: &str) -> String {
    let mut parts = date_key.split('-');
    let (_year, month, day) = match (parts.next(), parts.next(), parts.next()) {
        (Some(y), Some(m), Some(d)) => (y, m, d),
        _ => return date_key.to_string(),
    };
    let Ok(m) = month.parse::<usize>() else {
        return date_key.to_string();
    };
    let Ok(d) = day.parse::<u32>() else {
        return date_key.to_string();
    };
    let Some(month_name) = m.checked_sub(1).and_then(|i| MONTH_NAMES.get(i)) else {
        return date_key.to_string();
    };
    format!("{month_name} {d}")
}

/// Format a full human-readable date for bar hover callouts (e.g. `"Wed, Dec 16"` or `"Today, Dec 16"`).
pub(crate) fn format_full_date(weekday: &str, date_key: &str, is_today: bool) -> String {
    let compact = format_compact_date(date_key);
    if is_today {
        format!("Today, {compact}")
    } else {
        format!("{weekday}, {compact}")
    }
}

/// Build the 14 daily focus bars matching the 14-day bar chart order
/// (oldest day first, ending with `"Today"`).
pub(crate) fn build_focus_bars(stats: &Stats, now: f64) -> Vec<Bar> {
    (0..14)
        .rev()
        .map(|i| {
            let ts = now - i as f64 * DAY;
            let key = today_key(ts);
            let wd = deepwork_core::model::minute_of_week(ts) as usize / 1440;
            let weekday = DAY_NAMES[wd.min(6)];
            let focus_seconds = stats.get(&key).map(|d| d.focus_seconds).unwrap_or(0.0);
            Bar {
                label: if i == 0 {
                    "Today".into()
                } else {
                    format_compact_date(&key)
                },
                date: format_full_date(weekday, &key, i == 0),
                value: focus_seconds / 3600.0,
                highlight: i == 0,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FocusTableRow {
    pub day_label: String,
    pub date_key: String,
    pub duration: String,
    pub blocked_websites: u32,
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
            let day = stats.get(&key);
            let focus_seconds = day.map(|d| d.focus_seconds).unwrap_or(0.0);
            let blocked_websites = day.map(|d| d.blocked_websites).unwrap_or(0);
            FocusTableRow {
                day_label: if i == 0 {
                    "Today".into()
                } else {
                    DAY_NAMES[wd.min(6)].into()
                },
                date_key: key,
                duration: short_duration(focus_seconds),
                blocked_websites,
            }
        })
        .collect()
}

pub(crate) fn format_table_row_value(row: &FocusTableRow, filtering_active: bool) -> String {
    if filtering_active || row.blocked_websites > 0 {
        format!(
            "{} · {} blocked",
            row.duration,
            plural(row.blocked_websites as usize, "site", "sites")
        )
    } else {
        row.duration.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WebsiteBlockTileDisplay {
    pub visible: bool,
    pub value: String,
    pub subtitle: Option<&'static str>,
    pub show_open_settings: bool,
}

pub(crate) fn is_website_filtering_active(
    https_filter_supported: bool,
    status: Option<&Status>,
) -> bool {
    https_filter_supported && status.is_some_and(|s| s.settings.https_filter || s.net.filtering)
}

pub(crate) fn website_block_tile_display(
    https_filter_supported: bool,
    filtering_active: bool,
    websites_7d: u32,
    can_open_settings: bool,
) -> WebsiteBlockTileDisplay {
    if filtering_active {
        WebsiteBlockTileDisplay {
            visible: true,
            value: websites_7d.to_string(),
            subtitle: None,
            show_open_settings: false,
        }
    } else if websites_7d > 0 {
        WebsiteBlockTileDisplay {
            visible: true,
            value: websites_7d.to_string(),
            subtitle: Some("Live counting is off · past filtered sessions only"),
            show_open_settings: false,
        }
    } else if https_filter_supported {
        WebsiteBlockTileDisplay {
            visible: true,
            value: "Off".to_string(),
            subtitle: Some("Counting requires Filter all web traffic"),
            show_open_settings: can_open_settings,
        }
    } else {
        WebsiteBlockTileDisplay {
            visible: false,
            value: String::new(),
            subtitle: None,
            show_open_settings: false,
        }
    }
}

pub(crate) fn top_blocked_websites(stats: &Stats, now: f64, limit: usize) -> Vec<(String, u32)> {
    let mut sites: BTreeMap<String, u32> = BTreeMap::new();
    for i in 0..30 {
        if let Some(day) = stats.get(&day_key(i, now)) {
            for (domain, &count) in &day.websites {
                let entry = sites.entry(domain.clone()).or_default();
                *entry = entry.saturating_add(count);
            }
        }
    }
    let mut sites: Vec<_> = sites.into_iter().collect();
    sites.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    sites.truncate(limit);
    sites
}

pub(crate) fn format_stats_json(stats: &Stats) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(stats)
}

fn export_stats(ctx: &Rc<Ctx>) {
    let json_filter = gtk::FileFilter::new();
    json_filter.set_name(Some("JSON files"));
    json_filter.add_mime_type("application/json");
    json_filter.add_pattern("*.json");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&json_filter);
    filters.append(&all);

    let default_name = format!("deepwork-stats-{}.json", today_key(deepwork_core::now()));
    let dialog = gtk::FileDialog::builder()
        .title("Export Statistics")
        .initial_name(&default_name)
        .modal(true)
        .filters(&filters)
        .build();

    let win = ctx.window.clone();
    let ctx = ctx.clone();
    dialog.save(Some(&win), gio::Cancellable::NONE, move |res| {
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

        let store = ctx.store.clone();
        let ctx = ctx.clone();
        store.fetch_stats(400, move |stats_res| {
            let stats = match stats_res {
                Ok(stats) => stats,
                Err(e) => {
                    let msg = format!(
                        "Couldn't load statistics for export. {}",
                        crate::util::log_and_format_client_error(&e)
                    );
                    ctx.toast(&msg);
                    ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                    return;
                }
            };
            let json = match format_stats_json(&stats) {
                Ok(json) => json,
                Err(e) => {
                    let msg = crate::util::log_and_format_json_serialize_error(&e);
                    ctx.toast(&msg);
                    ctx.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                    return;
                }
            };
            match file.replace_contents(
                json.as_bytes(),
                None,
                false,
                gio::FileCreateFlags::REPLACE_DESTINATION,
                gio::Cancellable::NONE,
            ) {
                Ok(_) => {
                    let name = file
                        .basename()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| default_name.clone());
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
        });
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatsRenderKey {
    pub stats_version: u64,
    pub today: String,
    pub https_filter_supported: bool,
    pub filtering_active: bool,
    pub can_open_settings: bool,
    pub installed_len: usize,
}

pub(crate) fn should_rebuild_stats(
    last: &mut Option<StatsRenderKey>,
    stats_version: u64,
    now: f64,
    https_filter_supported: bool,
    filtering_active: bool,
    can_open_settings: bool,
    installed_len: usize,
) -> bool {
    let today = today_key(now);
    if let Some(prev) = last.as_ref()
        && prev.stats_version == stats_version
        && prev.today == today
        && prev.https_filter_supported == https_filter_supported
        && prev.filtering_active == filtering_active
        && prev.can_open_settings == can_open_settings
        && prev.installed_len == installed_len
    {
        return false;
    }
    *last = Some(StatsRenderKey {
        stats_version,
        today,
        https_filter_supported,
        filtering_active,
        can_open_settings,
        installed_len,
    });
    true
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let export = icon_button_labeled(
        "document-save-symbolic",
        "Export",
        "Export statistics as JSON",
    );
    let refresh = icon_button_labeled("view-refresh-symbolic", "Refresh", "Refresh statistics");
    header.pack_end(&refresh);
    header.pack_end(&export);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    // Focus tiles on the first row, weekly blocking tiles on the second.
    let tiles = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let focus_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let (t1, today) = tile("FOCUSED TODAY");
    let (t2, week) = tile("LAST 7 DAYS");
    let (t3, streak) = tile_with_subtitle("DAY STREAK", "10m+ daily focus");
    for t in [t1, t2, t3] {
        focus_tiles.append(&t);
    }
    let blocked_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let (t4, blocked_apps) = tile("APPS STOPPED (7D)");
    let (t5, blocked_websites_value, blocked_websites_subtitle) =
        a11y::stat_tile_with_dynamic_subtitle("WEBSITES BLOCKED (7D)");
    let open_settings_btn = gtk::Button::builder()
        .label("Open Settings")
        .halign(gtk::Align::Start)
        .margin_top(6)
        .visible(false)
        .build();
    {
        let ctx = ctx.clone();
        open_settings_btn.connect_clicked(move |_| ctx.go("settings"));
    }
    t5.append(&open_settings_btn);
    blocked_tiles.append(&t4);
    blocked_tiles.append(&t5);
    tiles.append(&focus_tiles);
    tiles.append(&blocked_tiles);
    for row in [&focus_tiles, &blocked_tiles] {
        ctx.narrow.add_setter(
            row,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        ctx.compact.add_setter(
            row,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
    }
    content.append(&tiles);

    let chart = BarChart::new();
    let chart_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    chart_card.add_css_class("chart-card");
    let chart_heading = a11y::heading_label("Focus time, last 14 days", 2, "heading");
    chart_heading.set_xalign(0.0);
    chart_heading.set_wrap(true);
    chart_heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    a11y::label_container(&chart_card, gtk::AccessibleRole::Group, &chart_heading);
    a11y::set_labelled_by(&chart.area, &[chart_heading.upcast_ref()]);
    chart_card.append(&chart_heading);
    chart_card.append(&chart.area);

    let table_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .margin_top(8)
        .build();
    table_list.add_css_class("boxed-list");
    a11y::set_label(&table_list, "Daily focus time, last 14 days");
    let table_expander_label = gtk::Label::builder()
        .label("Daily focus data (14 days)")
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build();
    let table_expander = gtk::Expander::builder()
        .label_widget(&table_expander_label)
        .expanded(false)
        .child(&table_list)
        .build();
    a11y::set_details(&chart.area, &[table_expander.upcast_ref()]);
    chart_card.append(&table_expander);
    content.append(&chart_card);

    let top_websites = adw::PreferencesGroup::builder()
        .title("Most blocked websites")
        .description("Times a blocked website was stopped in the last 30 days")
        .build();
    let top_websites_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    top_websites_list.add_css_class("boxed-list");
    top_websites.add(&top_websites_list);
    content.append(&top_websites);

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

    let installed: Rc<RefCell<Vec<apps::AppEntry>>> = Rc::default();
    let last_render: Rc<RefCell<Option<StatsRenderKey>>> = Rc::default();
    let update: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let refresh = refresh.clone();
        let installed = installed.clone();
        let last_render = last_render.clone();
        let top = top.clone();
        let top_list = top_list.clone();
        let t5 = t5.clone();
        let blocked_websites_value = blocked_websites_value.clone();
        let blocked_websites_subtitle = blocked_websites_subtitle.clone();
        let open_settings_btn = open_settings_btn.clone();
        Rc::new(move || {
            let now = deepwork_core::now();
            let stats_version = ctx.store.stats_version();
            let caps = ctx.store.capabilities();
            let status = ctx.store.status();
            let https_filter_supported = caps.https_filter;
            let filtering_active =
                is_website_filtering_active(https_filter_supported, status.as_deref());
            let can_open_settings =
                crate::pages::settings::has_interactive_content(&caps, status.as_deref());
            let installed_ref = installed.borrow();
            if !should_rebuild_stats(
                &mut last_render.borrow_mut(),
                stats_version,
                now,
                https_filter_supported,
                filtering_active,
                can_open_settings,
                installed_ref.len(),
            ) {
                return;
            }
            let stats = ctx.store.stats();
            let get = |k: &str| stats.get(k).cloned().unwrap_or_default();

            today
                .value
                .set_label(&short_duration(get(&day_key(0, now)).focus_seconds));
            let last7: Vec<_> = (0..7).map(|i| get(&day_key(i, now))).collect();
            week.value
                .set_label(&short_duration(last7.iter().map(|d| d.focus_seconds).sum()));
            blocked_apps.value.set_label(
                &last7
                    .iter()
                    .map(|d| d.blocked_apps)
                    .sum::<u32>()
                    .to_string(),
            );
            let websites_7d: u32 = last7.iter().map(|d| d.blocked_websites).sum();
            let tile_display = website_block_tile_display(
                https_filter_supported,
                filtering_active,
                websites_7d,
                can_open_settings,
            );
            t5.set_visible(tile_display.visible);
            if tile_display.visible {
                blocked_websites_value.set_label(&tile_display.value);
                a11y::set_stat_tile_subtitle(
                    &t5,
                    &blocked_websites_value,
                    &blocked_websites_subtitle,
                    tile_display.subtitle,
                );
                open_settings_btn.set_visible(tile_display.show_open_settings);
            }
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

            chart.set(build_focus_bars(&stats, now));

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
                        let value = gtk::Label::builder()
                            .label(format_table_row_value(&row_data, filtering_active))
                            .valign(gtk::Align::Center)
                            .css_classes(["numeric", "muted-text"])
                            .build();
                        row.add_suffix(&value);
                        list.append(&row);
                    }
                },
            );

            let websites = top_blocked_websites(&stats, now, 8);
            rebuild_listbox(&top_websites_list, &[refresh.upcast_ref()], |list| {
                for (domain, n) in &websites {
                    let row = adw::ActionRow::builder()
                        .title(gtk::glib::markup_escape_text(domain).as_str())
                        .build();
                    set_row_key(&row, domain);
                    row.add_suffix(&a11y::labeled_pill(
                        &n.to_string(),
                        "",
                        &format!("Blocked {}", plural(*n as usize, "time", "times")),
                    ));
                    list.append(&row);
                }
                top_websites.set_visible(!websites.is_empty());
            });

            let mut top_apps: BTreeMap<String, u32> = BTreeMap::new();
            for i in 0..30 {
                for (app, n) in get(&day_key(i, now)).apps {
                    *top_apps.entry(app).or_default() += n;
                }
            }
            let mut top_apps: Vec<_> = top_apps.into_iter().collect();
            top_apps.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            rebuild_listbox(&top_list, &[refresh.upcast_ref()], |list| {
                for (app, n) in top_apps.iter().take(8) {
                    let (name, icon) = apps::describe_rule(app, &installed_ref);
                    let row = adw::ActionRow::builder()
                        .title(gtk::glib::markup_escape_text(&name).as_str())
                        .build();
                    set_row_key(&row, app);
                    if name != *app {
                        row.set_subtitle(&gtk::glib::markup_escape_text(app));
                    }
                    let img = match icon {
                        Some(i) => gtk::Image::from_gicon(&i),
                        None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
                    };
                    img.set_pixel_size(24);
                    img.set_accessible_role(gtk::AccessibleRole::Presentation);
                    row.add_prefix(&img);
                    row.add_suffix(&a11y::labeled_pill(
                        &n.to_string(),
                        "",
                        &format!("Blocked {}", plural(*n as usize, "time", "times")),
                    ));
                    list.append(&row);
                }
                top.set_visible(!top_apps.is_empty());
            });
        })
    };
    update();
    {
        let update = update.clone();
        ctx.store.subscribe_ui(move || update());
    }
    // Discover installed apps off the GTK main thread so "Most blocked apps"
    // resolves friendly names and icons without stalling UI rendering.
    {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let scanned = apps::scan_installed();
            let _ = tx.send_blocking(scanned);
        });
        let top_weak = top_list.downgrade();
        let installed = installed.clone();
        let last_render = last_render.clone();
        let update = update.clone();
        gtk::glib::spawn_future_local(async move {
            let Ok(scanned) = rx.recv().await else {
                return;
            };
            if top_weak.upgrade().is_none() {
                return;
            }
            let resolved = apps::resolve_installed(scanned);
            *installed.borrow_mut() = resolved;
            *last_render.borrow_mut() = None;
            update();
        });
    }
    {
        let ctx = ctx.clone();
        export.connect_clicked(move |_| export_stats(&ctx));
    }
    {
        let ctx = ctx.clone();
        refresh.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx2 = ctx.clone();
            ctx.store.refresh_stats_then(move |res| {
                btn.set_sensitive(true);
                focus_guard.restore();
                match res {
                    Ok(()) => {
                        ctx2.announce(
                            "Statistics refreshed.",
                            gtk::AccessibleAnnouncementPriority::Medium,
                        );
                    }
                    Err(e) => {
                        let msg = format!(
                            "Couldn't refresh statistics. {}",
                            crate::util::log_and_format_client_error(&e)
                        );
                        ctx2.toast(&msg);
                        ctx2.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                    }
                }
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

    #[test]
    fn compact_and_full_date_formatting() {
        assert_eq!(format_compact_date("2026-12-05"), "Dec 5");
        assert_eq!(format_compact_date("2026-01-16"), "Jan 16");
        assert_eq!(format_compact_date("invalid"), "invalid");
        assert_eq!(format_full_date("Wed", "2026-12-16", false), "Wed, Dec 16");
        assert_eq!(format_full_date("Wed", "2026-12-16", true), "Today, Dec 16");
    }

    #[test]
    fn focus_bars_have_14_distinct_labels_and_full_dates() {
        let mut stats = Stats::new();
        stats.insert(day_key(0, SAMPLE_NOW), day_with_focus(3600.0));
        let bars = build_focus_bars(&stats, SAMPLE_NOW);
        assert_eq!(bars.len(), 14);
        assert_eq!(bars[13].label, "Today");
        assert!(bars[13].highlight);
        assert!(bars[13].date.starts_with("Today, "));
        let unique: std::collections::BTreeSet<&str> =
            bars.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(unique.len(), 14, "all 14 X-axis labels must be distinct");
        assert!(bars.iter().all(|b| !b.date.is_empty()));
    }

    #[test]
    fn focus_table_row_formatting_with_and_without_websites() {
        let mut stats = Stats::new();
        stats.insert(
            day_key(0, SAMPLE_NOW),
            DayStats {
                focus_seconds: 5400.0,
                blocked_websites: 1,
                ..Default::default()
            },
        );
        stats.insert(
            day_key(1, SAMPLE_NOW),
            DayStats {
                focus_seconds: 1800.0,
                blocked_websites: 12,
                ..Default::default()
            },
        );

        let rows = build_focus_table_rows(&stats, SAMPLE_NOW);
        assert_eq!(rows[13].blocked_websites, 1);
        assert_eq!(rows[12].blocked_websites, 12);
        assert_eq!(rows[11].blocked_websites, 0);

        // When filtering is inactive, rows with recorded blocks still show their
        // site count, while zero-block rows show only the focus duration.
        assert_eq!(
            format_table_row_value(&rows[13], false),
            "1h 30m · 1 site blocked"
        );
        assert_eq!(
            format_table_row_value(&rows[12], false),
            "30m · 12 sites blocked"
        );
        assert_eq!(format_table_row_value(&rows[11], false), "0m");

        // When filtering is active, all rows include the blocked-site suffix.
        assert_eq!(
            format_table_row_value(&rows[13], true),
            "1h 30m · 1 site blocked"
        );
        assert_eq!(
            format_table_row_value(&rows[12], true),
            "30m · 12 sites blocked"
        );
        assert_eq!(
            format_table_row_value(&rows[11], true),
            "0m · 0 sites blocked"
        );
    }

    #[test]
    fn website_block_tile_display_covers_inactive_historical_active_and_unsupported_states() {
        // Default Linux install: capability supported, filtering off, zero recorded blocks.
        let inactive_zero = website_block_tile_display(true, false, 0, true);
        assert_eq!(
            inactive_zero,
            WebsiteBlockTileDisplay {
                visible: true,
                value: "Off".into(),
                subtitle: Some("Counting requires Filter all web traffic"),
                show_open_settings: true,
            }
        );

        // Hide the Open Settings button if Settings has no interactive content.
        let no_settings = website_block_tile_display(true, false, 0, false);
        assert!(!no_settings.show_open_settings);
        assert!(no_settings.visible);
        assert_eq!(no_settings.value, "Off");

        // Filtering currently off, but past filtered sessions recorded website blocks.
        let inactive_history = website_block_tile_display(true, false, 14, true);
        assert_eq!(
            inactive_history,
            WebsiteBlockTileDisplay {
                visible: true,
                value: "14".into(),
                subtitle: Some("Live counting is off · past filtered sessions only"),
                show_open_settings: false,
            }
        );

        // Active filtering: numeric count (including 0), no subtitle, no Open Settings button.
        let active_zero = website_block_tile_display(true, true, 0, true);
        assert_eq!(
            active_zero,
            WebsiteBlockTileDisplay {
                visible: true,
                value: "0".into(),
                subtitle: None,
                show_open_settings: false,
            }
        );
        let active_nonzero = website_block_tile_display(true, true, 9, true);
        assert_eq!(
            active_nonzero,
            WebsiteBlockTileDisplay {
                visible: true,
                value: "9".into(),
                subtitle: None,
                show_open_settings: false,
            }
        );

        // Platform without https_filter support and no historical counts hides the tile.
        let unsupported_zero = website_block_tile_display(false, false, 0, true);
        assert!(!unsupported_zero.visible);
        assert!(!unsupported_zero.show_open_settings);

        // Platform without https_filter support still displays imported historical counts.
        let unsupported_history = website_block_tile_display(false, false, 5, true);
        assert!(unsupported_history.visible);
        assert_eq!(unsupported_history.value, "5");
        assert!(unsupported_history.subtitle.is_some());
        assert!(!unsupported_history.show_open_settings);
    }

    #[test]
    fn website_filtering_active_checks_capability_and_status_flags() {
        assert!(!is_website_filtering_active(true, None));
        assert!(!is_website_filtering_active(false, None));

        let mut status = Status::default();
        assert!(!is_website_filtering_active(true, Some(&status)));

        status.settings.https_filter = true;
        assert!(is_website_filtering_active(true, Some(&status)));
        assert!(!is_website_filtering_active(false, Some(&status)));

        status.settings.https_filter = false;
        status.net.filtering = true;
        assert!(is_website_filtering_active(true, Some(&status)));
        assert!(!is_website_filtering_active(false, Some(&status)));
    }

    #[test]
    fn top_blocked_websites_aggregates_last_30_days_and_sorts() {
        let mut stats = Stats::new();
        stats.insert(
            day_key(0, SAMPLE_NOW),
            DayStats {
                websites: BTreeMap::from([("reddit.com".into(), 4), ("youtube.com".into(), 2)]),
                ..Default::default()
            },
        );
        stats.insert(
            day_key(15, SAMPLE_NOW),
            DayStats {
                websites: BTreeMap::from([("youtube.com".into(), 7), ("x.com".into(), 4)]),
                ..Default::default()
            },
        );
        // Outside 30-day window: must be ignored.
        stats.insert(
            day_key(31, SAMPLE_NOW),
            DayStats {
                websites: BTreeMap::from([("old.example".into(), 99)]),
                ..Default::default()
            },
        );

        let top = top_blocked_websites(&stats, SAMPLE_NOW, 8);
        assert_eq!(
            top,
            vec![
                ("youtube.com".into(), 9),
                ("reddit.com".into(), 4),
                ("x.com".into(), 4),
            ]
        );
        assert_eq!(top_blocked_websites(&stats, SAMPLE_NOW, 2).len(), 2);
    }

    #[test]
    fn format_stats_json_produces_valid_pretty_json() {
        let mut stats = Stats::new();
        stats.insert(
            day_key(0, SAMPLE_NOW),
            DayStats {
                focus_seconds: 1200.0,
                blocked_apps: 2,
                apps: BTreeMap::from([("steam".into(), 2)]),
                blocked_websites: 5,
                websites: BTreeMap::from([("reddit.com".into(), 5)]),
            },
        );
        let json = format_stats_json(&stats).unwrap();
        assert!(json.contains('\n'), "export JSON should be pretty-printed");
        let parsed: Stats = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, stats);
    }

    #[test]
    fn render_guard_skips_unchanged_ticks_and_rebuilds_on_version_or_day_change() {
        let mut last = None;

        // First call always rebuilds.
        assert!(should_rebuild_stats(
            &mut last, 0, SAMPLE_NOW, true, false, true, 0
        ));

        // Subsequent 1-second ticks with identical version/day/filter/installed skip rebuild.
        assert!(!should_rebuild_stats(
            &mut last,
            0,
            SAMPLE_NOW + 1.0,
            true,
            false,
            true,
            0
        ));
        assert!(!should_rebuild_stats(
            &mut last,
            0,
            SAMPLE_NOW + 29.0,
            true,
            false,
            true,
            0
        ));

        // Toggling active filter state triggers an immediate rebuild.
        assert!(should_rebuild_stats(
            &mut last,
            0,
            SAMPLE_NOW + 29.5,
            true,
            true,
            true,
            0
        ));
        assert!(!should_rebuild_stats(
            &mut last,
            0,
            SAMPLE_NOW + 29.75,
            true,
            true,
            true,
            0
        ));

        // Version increment triggers rebuild, then steady-state skips again.
        assert!(should_rebuild_stats(
            &mut last,
            1,
            SAMPLE_NOW + 30.0,
            true,
            true,
            true,
            0
        ));
        assert!(!should_rebuild_stats(
            &mut last,
            1,
            SAMPLE_NOW + 31.0,
            true,
            true,
            true,
            0
        ));

        // Midnight date rollover triggers rebuild even with unchanged stats_version.
        let next_day = SAMPLE_NOW + DAY;
        assert!(should_rebuild_stats(
            &mut last, 1, next_day, true, true, true, 0
        ));
        assert!(!should_rebuild_stats(
            &mut last,
            1,
            next_day + 1.0,
            true,
            true,
            true,
            0
        ));

        // Capability change triggers rebuild.
        assert!(should_rebuild_stats(
            &mut last,
            1,
            next_day + 2.0,
            false,
            false,
            true,
            0
        ));
        assert!(!should_rebuild_stats(
            &mut last,
            1,
            next_day + 3.0,
            false,
            false,
            true,
            0
        ));

        // Installed app scan completion (len change or explicit reset) triggers rebuild.
        assert!(should_rebuild_stats(
            &mut last,
            1,
            next_day + 4.0,
            false,
            false,
            true,
            12
        ));
        last = None;
        assert!(should_rebuild_stats(
            &mut last,
            1,
            next_day + 5.0,
            false,
            false,
            true,
            12
        ));
    }

    #[test]
    fn unchanged_tick_access_is_o1_on_60_day_stats() {
        use std::time::Instant;

        // Build a realistic 60-day Stats map with per-day blocked apps and websites.
        let mut stats = Stats::new();
        for i in 0..60 {
            let mut apps = BTreeMap::new();
            let mut websites = BTreeMap::new();
            for j in 0..20 {
                apps.insert(format!("app-{j}.desktop"), (j + 1) as u32);
                websites.insert(format!("site-{j}.example.com"), (j + 2) as u32);
            }
            stats.insert(
                day_key(i, SAMPLE_NOW),
                DayStats {
                    focus_seconds: 7200.0 + i as f64,
                    blocked_apps: 210,
                    apps,
                    blocked_websites: 230,
                    websites,
                },
            );
        }

        let shared = Rc::new(stats.clone());
        let ticks = 100u64;

        // New path: Rc<Stats> lookup (dashboard) + O(1) render guard (stats page).
        let mut guard = None;
        assert!(should_rebuild_stats(
            &mut guard, 1, SAMPLE_NOW, true, true, true, 10
        ));
        let t_new = Instant::now();
        let mut focus_sum = 0.0;
        let mut rebuilds = 0usize;
        for t in 1..=ticks {
            let now = SAMPLE_NOW + t as f64;
            let handle = Rc::clone(&shared);
            assert!(Rc::ptr_eq(&handle, &shared));
            focus_sum += handle
                .get(&today_key(now))
                .map(|d| d.focus_seconds)
                .unwrap_or(0.0);
            if should_rebuild_stats(&mut guard, 1, now, true, true, true, 10) {
                rebuilds += 1;
            }
        }
        let new_elapsed = t_new.elapsed();
        assert_eq!(rebuilds, 0);
        assert!(focus_sum > 0.0);

        // Legacy path: deep Stats::clone + serde_json::to_string via signature(&stats).
        let t_old = Instant::now();
        let mut sig_len = 0usize;
        for _ in 1..=ticks {
            let cloned_dash = stats.clone();
            let _ = cloned_dash
                .get(&today_key(SAMPLE_NOW))
                .map(|d| d.focus_seconds)
                .unwrap_or(0.0);
            let cloned_stats = stats.clone();
            sig_len += crate::util::signature(&cloned_stats).len();
        }
        let old_elapsed = t_old.elapsed();
        assert!(sig_len > 0);

        eprintln!(
            "60-day stats x {ticks} unchanged ticks: new={new_elapsed:?} vs legacy={old_elapsed:?}"
        );
        assert!(
            new_elapsed < old_elapsed,
            "expected Rc + version guard ({new_elapsed:?}) to beat deep clone + JSON signature ({old_elapsed:?})"
        );
    }
}
