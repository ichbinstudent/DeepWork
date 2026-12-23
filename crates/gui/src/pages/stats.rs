//! "Statistics" page.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::DAY_NAMES;
use deepwork_core::model::{
    DAY, DEFAULT_STREAK_GOAL_MINUTES, enumerate_date_range, today_key, weekday_index_for_date_key,
};
use deepwork_core::protocol::{DayStats, FREEZE_SESSION_BLOCK_ID, SessionRecord, Stats, Status};

use crate::a11y;
use crate::apps;
use crate::util::{AsyncFocusGuard, icon_button_labeled, plural, short_duration};
use crate::widgets::chart::Bar;
use crate::window::Ctx;

mod export;
mod filters;
#[cfg(test)]
pub(crate) mod history;
#[cfg(not(test))]
mod history;
mod sections;

use export::show_export_dialog;
use filters::FilterBarSection;
use history::SessionHistorySection;
use sections::{FocusChartSection, SummaryTilesSection, SummaryTilesUpdate, TopBlockedSection};

const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DateRangePreset {
    Days7,
    Days14,
    Days30,
    Days90,
    Days365,
    Custom,
}

impl DateRangePreset {
    const ALL: [Self; 6] = [
        Self::Days7,
        Self::Days14,
        Self::Days30,
        Self::Days90,
        Self::Days365,
        Self::Custom,
    ];

    pub(super) fn from_index(idx: u32) -> Self {
        Self::ALL.get(idx as usize).copied().unwrap_or(Self::Days14)
    }

    fn days(self) -> Option<u32> {
        match self {
            Self::Days7 => Some(7),
            Self::Days14 => Some(14),
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Days365 => Some(365),
            Self::Custom => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedDateRange {
    pub dates: Vec<String>,
    pub start_date: String,
    pub end_date: String,
    pub range_label: String,
    pub tile_title: String,
    pub short_label: String,
}

/// Resolve a preset or custom date range into chronological `"YYYY-MM-DD"`
/// keys (inclusive, capped at 400 days).
pub(crate) fn resolve_date_range(
    preset: DateRangePreset,
    custom_start: &str,
    custom_end: &str,
    now: f64,
) -> Result<ResolvedDateRange, &'static str> {
    if let Some(days) = preset.days() {
        let dates: Vec<String> = (0..i64::from(days))
            .rev()
            .map(|i| day_key(i, now))
            .collect();
        let start_date = dates.first().cloned().unwrap_or_default();
        let end_date = dates.last().cloned().unwrap_or_default();
        return Ok(ResolvedDateRange {
            dates,
            start_date,
            end_date,
            range_label: format!("last {days} days"),
            tile_title: format!("LAST {days} DAYS"),
            short_label: format!("{days}D"),
        });
    }

    let dates = enumerate_date_range(custom_start, custom_end, 400)?;
    let start_date = dates.first().cloned().unwrap_or_default();
    let end_date = dates.last().cloned().unwrap_or_default();
    Ok(ResolvedDateRange {
        dates,
        range_label: format!("{start_date} to {end_date}"),
        tile_title: "SELECTED RANGE".into(),
        short_label: "RANGE".into(),
        start_date,
        end_date,
    })
}

/// Project a `DayStats` record for either all blocks (`None`) or a specific
/// block ID (`Some(id)`).
pub(crate) fn project_day_for_block(day: &DayStats, block_id: Option<&str>) -> DayStats {
    let Some(id) = block_id else {
        return day.clone();
    };
    let Some(b) = day.blocks.get(id) else {
        return DayStats::default();
    };
    DayStats {
        focus_seconds: b.focus_seconds,
        blocked_apps: b.blocked_apps,
        apps: b.apps.clone(),
        blocked_websites: b.blocked_websites,
        websites: b.websites.clone(),
        blocks: BTreeMap::new(),
    }
}

/// Consecutive days (up to 365) with at least `goal_minutes` of focus time.
/// Today counts if reached, and does not break an active streak if not yet reached.
pub(crate) fn compute_streak(
    stats: &Stats,
    now: f64,
    block_id: Option<&str>,
    goal_minutes: u32,
) -> u32 {
    let threshold = f64::from(goal_minutes.max(1)) * 60.0;
    let mut n = 0u32;
    for i in 0..365 {
        let f = stats
            .get(&day_key(i, now))
            .map(|d| project_day_for_block(d, block_id).focus_seconds)
            .unwrap_or(0.0);
        if f >= threshold {
            n += 1;
        } else if i > 0 {
            break;
        }
    }
    n
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockOption {
    pub id: Option<String>,
    pub label: String,
}

/// Build the list of block filter choices: "All blocks", active blocks from
/// daemon `Status`, "Freeze" if present in history, and any deleted block IDs
/// still referenced in `stats` or `sessions` (falling back to historical
/// `block_name` snapshots).
pub(crate) fn build_block_options(
    status: Option<&Status>,
    stats: &Stats,
    session_names: &BTreeMap<String, String>,
) -> Vec<BlockOption> {
    let mut opts = vec![BlockOption {
        id: None,
        label: "All blocks".into(),
    }];
    let mut seen: BTreeSet<String> = BTreeSet::new();
    if let Some(s) = status {
        for b in &s.blocks {
            if seen.insert(b.id.clone()) {
                opts.push(BlockOption {
                    id: Some(b.id.clone()),
                    label: b.config.name.clone(),
                });
            }
        }
    }
    let mut historical: BTreeSet<String> = BTreeSet::new();
    for day in stats.values() {
        for id in day.blocks.keys() {
            if !seen.contains(id) {
                historical.insert(id.clone());
            }
        }
    }
    for id in session_names.keys() {
        if !seen.contains(id) {
            historical.insert(id.clone());
        }
    }
    if historical.remove(FREEZE_SESSION_BLOCK_ID) {
        opts.push(BlockOption {
            id: Some(FREEZE_SESSION_BLOCK_ID.into()),
            label: "Freeze".into(),
        });
    }
    for id in historical {
        let label = match session_names.get(&id).map(String::as_str) {
            Some(name) if !name.trim().is_empty() => format!("{name} (deleted)"),
            _ => format!("Deleted block ({id})"),
        };
        opts.push(BlockOption {
            id: Some(id),
            label,
        });
    }
    opts
}

fn weekday_for_date_key(date_key: &str) -> &'static str {
    weekday_index_for_date_key(date_key)
        .and_then(|idx| DAY_NAMES.get(idx).copied())
        .unwrap_or("")
}

pub(super) fn day_key(offset: i64, now: f64) -> String {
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
#[cfg(test)]
pub(crate) fn build_focus_bars(stats: &Stats, now: f64) -> Vec<Bar> {
    let dates: Vec<String> = (0..14).rev().map(|i| day_key(i, now)).collect();
    build_focus_bars_for_dates(stats, &dates, now, None)
}

/// Build daily focus bars for an arbitrary chronological list of date keys and
/// optional block filter.
pub(crate) fn build_focus_bars_for_dates(
    stats: &Stats,
    dates: &[String],
    now: f64,
    block_id: Option<&str>,
) -> Vec<Bar> {
    let today = today_key(now);
    dates
        .iter()
        .map(|key| {
            let is_today = *key == today;
            let weekday = weekday_for_date_key(key);
            let focus_seconds = stats
                .get(key)
                .map(|d| project_day_for_block(d, block_id).focus_seconds)
                .unwrap_or(0.0);
            Bar {
                label: if is_today {
                    "Today".into()
                } else {
                    format_compact_date(key)
                },
                date: format_full_date(weekday, key, is_today),
                value: focus_seconds / 3600.0,
                highlight: is_today,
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
#[cfg(test)]
pub(crate) fn build_focus_table_rows(stats: &Stats, now: f64) -> Vec<FocusTableRow> {
    let dates: Vec<String> = (0..14).rev().map(|i| day_key(i, now)).collect();
    build_focus_table_rows_for_dates(stats, &dates, now, None)
}

/// Build daily focus table rows for an arbitrary chronological list of date
/// keys and optional block filter.
pub(crate) fn build_focus_table_rows_for_dates(
    stats: &Stats,
    dates: &[String],
    now: f64,
    block_id: Option<&str>,
) -> Vec<FocusTableRow> {
    let today = today_key(now);
    dates
        .iter()
        .map(|key| {
            let is_today = *key == today;
            let day = stats.get(key).map(|d| project_day_for_block(d, block_id));
            let focus_seconds = day.as_ref().map(|d| d.focus_seconds).unwrap_or(0.0);
            let blocked_websites = day.as_ref().map(|d| d.blocked_websites).unwrap_or(0);
            FocusTableRow {
                day_label: if is_today {
                    "Today".into()
                } else {
                    weekday_for_date_key(key).into()
                },
                date_key: key.clone(),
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

#[cfg(test)]
pub(crate) fn top_blocked_websites(stats: &Stats, now: f64, limit: usize) -> Vec<(String, u32)> {
    let dates: Vec<String> = (0..30).rev().map(|i| day_key(i, now)).collect();
    top_blocked_websites_for_dates(stats, &dates, None, limit)
}

pub(crate) fn top_blocked_websites_for_dates(
    stats: &Stats,
    dates: &[String],
    block_id: Option<&str>,
    limit: usize,
) -> Vec<(String, u32)> {
    let mut sites: BTreeMap<String, u32> = BTreeMap::new();
    for key in dates {
        if let Some(day) = stats.get(key) {
            let proj = project_day_for_block(day, block_id);
            for (domain, count) in proj.websites {
                let entry = sites.entry(domain).or_default();
                *entry = entry.saturating_add(count);
            }
        }
    }
    let mut sites: Vec<_> = sites.into_iter().collect();
    sites.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    sites.truncate(limit);
    sites
}

pub(crate) fn top_blocked_apps_for_dates(
    stats: &Stats,
    dates: &[String],
    block_id: Option<&str>,
    limit: usize,
) -> Vec<(String, u32)> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for key in dates {
        if let Some(day) = stats.get(key) {
            let proj = project_day_for_block(day, block_id);
            for (app, count) in proj.apps {
                let entry = counts.entry(app).or_default();
                *entry = entry.saturating_add(count);
            }
        }
    }
    let mut apps_vec: Vec<_> = counts.into_iter().collect();
    apps_vec.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    apps_vec.truncate(limit);
    apps_vec
}

pub(crate) fn format_stats_json(stats: &Stats) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(stats)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatsRenderKey {
    pub stats_version: u64,
    pub today: String,
    pub https_filter_supported: bool,
    pub filtering_active: bool,
    pub can_open_settings: bool,
    pub installed_len: usize,
    pub streak_goal: u32,
    pub block_id: Option<String>,
    pub start_date: String,
    pub end_date: String,
}

impl StatsRenderKey {
    pub(crate) fn needs_rebuild(last: &mut Option<Self>, next: Self) -> bool {
        if last.as_ref() == Some(&next) {
            return false;
        }
        *last = Some(next);
        true
    }
}

#[cfg(test)]
pub(crate) fn should_rebuild_stats(
    last: &mut Option<StatsRenderKey>,
    stats_version: u64,
    now: f64,
    https_filter_supported: bool,
    filtering_active: bool,
    can_open_settings: bool,
    installed_len: usize,
) -> bool {
    StatsRenderKey::needs_rebuild(
        last,
        StatsRenderKey {
            stats_version,
            today: today_key(now),
            https_filter_supported,
            filtering_active,
            can_open_settings,
            installed_len,
            streak_goal: DEFAULT_STREAK_GOAL_MINUTES,
            block_id: None,
            start_date: String::new(),
            end_date: String::new(),
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryReloadKey {
    pub block_id: Option<String>,
    pub start_date: String,
    pub end_date: String,
}

impl HistoryReloadKey {
    pub(crate) fn needs_reload(last: &mut Option<Self>, next: Self) -> bool {
        if last.as_ref() == Some(&next) {
            return false;
        }
        *last = Some(next);
        true
    }
}

fn spawn_installed_apps_scan(
    top_weak: gtk::glib::WeakRef<gtk::ListBox>,
    installed: Rc<RefCell<Vec<apps::AppEntry>>>,
    last_render_key: Rc<RefCell<Option<StatsRenderKey>>>,
    update: Rc<dyn Fn()>,
) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let scanned = apps::scan_installed();
        let _ = tx.send_blocking(scanned);
    });
    gtk::glib::spawn_future_local(async move {
        let Ok(scanned) = rx.recv().await else {
            return;
        };
        if top_weak.upgrade().is_none() {
            return;
        }
        let resolved = apps::resolve_installed(scanned);
        *installed.borrow_mut() = resolved;
        *last_render_key.borrow_mut() = None;
        update();
    });
}

fn wire_refresh_button(
    refresh: &gtk::Button,
    ctx: &Rc<Ctx>,
    last_history_key: Rc<RefCell<Option<HistoryReloadKey>>>,
    last_render_key: Rc<RefCell<Option<StatsRenderKey>>>,
    update: Rc<dyn Fn()>,
) {
    let ctx = ctx.clone();
    refresh.connect_clicked(move |btn| {
        let focus_guard = AsyncFocusGuard::capture(btn);
        btn.set_sensitive(false);
        let btn = btn.clone();
        let ctx2 = ctx.clone();
        let last_history_key = last_history_key.clone();
        let last_render_key = last_render_key.clone();
        let update = update.clone();
        ctx.store.refresh_stats_then(move |res| {
            btn.set_sensitive(true);
            focus_guard.restore();
            match res {
                Ok(()) => {
                    *last_history_key.borrow_mut() = None;
                    *last_render_key.borrow_mut() = None;
                    update();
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
                    ctx2.toast_error(&msg);
                }
            }
        });
    });
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let export = icon_button_labeled(
        "document-save-symbolic",
        "Export",
        "Export statistics as CSV or JSON",
    );
    let refresh = icon_button_labeled("view-refresh-symbolic", "Refresh", "Refresh statistics");
    header.pack_end(&refresh);
    header.pack_end(&export);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    let heading = a11y::heading_label("Statistics", 1, "title-1");
    heading.set_xalign(0.0);
    heading.set_wrap(true);
    heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    content.append(&heading);

    let filter_bar = FilterBarSection::new(ctx, deepwork_core::now());
    let summary_tiles = SummaryTilesSection::new(ctx);
    let focus_chart = FocusChartSection::new();
    let top_blocked = TopBlockedSection::new();
    let history_section = SessionHistorySection::new(ctx);

    content.append(filter_bar.widget());
    content.append(summary_tiles.widget());
    content.append(focus_chart.widget());
    content.append(top_blocked.websites_widget());
    content.append(top_blocked.apps_widget());
    content.append(history_section.widget());

    let installed: Rc<RefCell<Vec<apps::AppEntry>>> = Rc::default();
    let last_render_key: Rc<RefCell<Option<StatsRenderKey>>> = Rc::default();
    let last_history_key: Rc<RefCell<Option<HistoryReloadKey>>> = Rc::default();
    let top_weak = top_blocked.apps_list_weak();

    let update: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let refresh = refresh.clone();
        let installed = installed.clone();
        let last_render_key = last_render_key.clone();
        let last_history_key = last_history_key.clone();
        let filter_bar = filter_bar.clone();
        let history_section = history_section.clone();
        Rc::new(move || {
            let now = deepwork_core::now();
            let stats_version = ctx.store.stats_version();
            let caps = ctx.store.capabilities();
            let status = ctx.store.status();
            let stats = ctx.store.stats();
            let https_filter_supported = caps.https_filter;
            let filtering_active =
                is_website_filtering_active(https_filter_supported, status.as_deref());
            let can_open_settings = true;
            let streak_goal = status
                .as_ref()
                .map(|s| s.settings.streak_goal_minutes)
                .unwrap_or(DEFAULT_STREAK_GOAL_MINUTES);

            filter_bar.sync_blocks(status.as_deref(), &stats);
            let resolved = filter_bar.resolve_range(now);
            let block_id_owned = filter_bar.selected_block_id();
            let block_id = block_id_owned.as_deref();
            let installed_ref = installed.borrow();

            let next_key = StatsRenderKey {
                stats_version,
                today: today_key(now),
                https_filter_supported,
                filtering_active,
                can_open_settings,
                installed_len: installed_ref.len(),
                streak_goal,
                block_id: block_id_owned.clone(),
                start_date: resolved.start_date.clone(),
                end_date: resolved.end_date.clone(),
            };
            if !StatsRenderKey::needs_rebuild(&mut last_render_key.borrow_mut(), next_key) {
                return;
            }

            let hist_key = HistoryReloadKey {
                block_id: block_id_owned.clone(),
                start_date: resolved.start_date.clone(),
                end_date: resolved.end_date.clone(),
            };
            if HistoryReloadKey::needs_reload(&mut last_history_key.borrow_mut(), hist_key) {
                history_section.reload(
                    block_id_owned.clone(),
                    Some(resolved.start_date.clone()),
                    Some(resolved.end_date.clone()),
                );
            }

            summary_tiles.update(&SummaryTilesUpdate {
                stats: &stats,
                resolved: &resolved,
                now,
                block_id,
                streak_goal,
                https_filter_supported,
                filtering_active,
                can_open_settings,
            });
            focus_chart.update(
                &stats,
                &resolved,
                now,
                block_id,
                filtering_active,
                refresh.upcast_ref(),
            );
            top_blocked.update(
                &stats,
                &resolved,
                block_id,
                &installed_ref,
                refresh.upcast_ref(),
            );
        })
    };

    // Learn deleted block names from loaded session history records.
    {
        let filter_bar = filter_bar.clone();
        let update = update.clone();
        history_section.set_on_loaded(move |sessions: &[SessionRecord]| {
            if filter_bar.record_session_names(sessions) {
                update();
            }
        });
    }

    filter_bar.connect_changed(update.clone());

    update();
    {
        let update = update.clone();
        ctx.store.subscribe_ui(move || update());
    }

    // Discover installed apps off the GTK main thread so "Most blocked apps"
    // resolves friendly names and icons without stalling UI rendering.
    spawn_installed_apps_scan(top_weak, installed, last_render_key.clone(), update.clone());

    {
        let ctx = ctx.clone();
        let filter_bar = filter_bar.clone();
        let history_section = history_section.clone();
        export.connect_clicked(move |btn| {
            show_export_dialog(
                &ctx,
                filter_bar.export_context(deepwork_core::now(), history_section.active_query()),
                btn.upcast_ref(),
            );
        });
    }
    wire_refresh_button(&refresh, ctx, last_history_key, last_render_key, update);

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
                blocks: BTreeMap::new(),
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
                    blocks: BTreeMap::new(),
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

    #[test]
    fn csv_escaping_and_formula_neutralization() {
        use deepwork_core::protocol::SessionTrigger;
        use export::{
            csv_escape_field, format_daily_stats_csv, format_sessions_csv, neutralize_csv_formula,
        };

        assert_eq!(neutralize_csv_formula("=SUM(A1:A2)"), "'=SUM(A1:A2)");
        assert_eq!(neutralize_csv_formula("+1+2"), "'+1+2");
        assert_eq!(neutralize_csv_formula("-cmd"), "'-cmd");
        assert_eq!(neutralize_csv_formula("@HYPERLINK"), "'@HYPERLINK");
        assert_eq!(neutralize_csv_formula("Normal text"), "Normal text");

        assert_eq!(csv_escape_field("hello, world"), "\"hello, world\"");
        assert_eq!(csv_escape_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_escape_field("line1\nline2"), "\"line1\nline2\"");

        let sessions = vec![
            SessionRecord {
                id: "1".into(),
                block_id: "b1".into(),
                block_name: "=EVIL(\"x\")".into(),
                trigger: SessionTrigger::Manual,
                start_ts: SAMPLE_NOW,
                end_ts: Some(SAMPLE_NOW + 1800.0),
                focus_seconds: 1800.0,
                blocked_count: 3,
                note: "+note, with \"quotes\"".into(),
            },
            SessionRecord {
                id: "=1+1".into(),
                block_id: "+1+1".into(),
                block_name: "Safe".into(),
                trigger: SessionTrigger::Freeze,
                start_ts: SAMPLE_NOW,
                end_ts: Some(SAMPLE_NOW + 60.0),
                focus_seconds: 60.0,
                blocked_count: 0,
                note: String::new(),
            },
        ];
        let csv = format_sessions_csv(&sessions);
        assert!(csv.starts_with("id,block_id,block_name,trigger,start_time,end_time,focus_seconds,blocked_count,note\r\n"));
        assert!(csv.contains("\"'=EVIL(\"\"x\"\")\""));
        assert!(csv.contains("\"'+note, with \"\"quotes\"\"\""));
        assert!(csv.contains("\r\n'=1+1,'+1+1,Safe,freeze,"));

        let mut stats = Stats::new();
        stats.insert("2026-12-16".into(), day_with_focus(900.0));
        stats.insert("=1+1".into(), day_with_focus(60.0));
        let daily_csv = format_daily_stats_csv(&stats, Some(&["2026-12-16".into()]));
        assert!(daily_csv.contains("2026-12-16,900.0,15.00,0,0\r\n"));
        let all_daily_csv = format_daily_stats_csv(&stats, None);
        assert!(all_daily_csv.contains("\r\n'=1+1,60.0,1.00,0,0\r\n"));
        let filtered_formula_csv = format_daily_stats_csv(&stats, Some(&["=1+1".into()]));
        assert!(filtered_formula_csv.contains("\r\n'=1+1,60.0,1.00,0,0\r\n"));
    }

    #[test]
    fn configurable_streak_goal_and_per_block_projection() {
        use deepwork_core::protocol::BlockDayStats;

        let mut stats = Stats::new();
        for i in 0..5 {
            let mut blocks = BTreeMap::new();
            blocks.insert(
                "b1".into(),
                BlockDayStats {
                    focus_seconds: 1800.0, // 30m
                    blocked_apps: 1,
                    apps: BTreeMap::from([("steam".into(), 1)]),
                    blocked_websites: 2,
                    websites: BTreeMap::from([("reddit.com".into(), 2)]),
                },
            );
            stats.insert(
                day_key(i, SAMPLE_NOW),
                DayStats {
                    focus_seconds: 2400.0, // 40m
                    blocked_apps: 3,
                    apps: BTreeMap::from([("steam".into(), 3)]),
                    blocked_websites: 5,
                    websites: BTreeMap::from([("reddit.com".into(), 5)]),
                    blocks,
                },
            );
        }
        // Default 10m goal -> 5-day streak; 45m goal -> 0-day streak; 30m goal -> 5-day streak for b1.
        assert_eq!(compute_streak(&stats, SAMPLE_NOW, None, 10), 5);
        assert_eq!(compute_streak(&stats, SAMPLE_NOW, None, 45), 0);
        assert_eq!(compute_streak(&stats, SAMPLE_NOW, Some("b1"), 30), 5);
        assert_eq!(compute_streak(&stats, SAMPLE_NOW, Some("b1"), 35), 0);
    }

    #[test]
    fn resolve_date_range_presets_and_validation() {
        let r7 = resolve_date_range(DateRangePreset::Days7, "", "", SAMPLE_NOW).unwrap();
        assert_eq!(r7.dates.len(), 7);
        assert_eq!(r7.tile_title, "LAST 7 DAYS");

        let custom = resolve_date_range(
            DateRangePreset::Custom,
            "2026-12-01",
            "2026-12-05",
            SAMPLE_NOW,
        )
        .unwrap();
        assert_eq!(custom.dates.len(), 5);
        assert_eq!(custom.dates[0], "2026-12-01");
        assert_eq!(custom.dates[4], "2026-12-05");

        assert!(
            resolve_date_range(
                DateRangePreset::Custom,
                "2026-12-10",
                "2026-12-01",
                SAMPLE_NOW
            )
            .is_err()
        );
        assert!(
            resolve_date_range(
                DateRangePreset::Custom,
                "2025-01-01",
                "2026-12-01",
                SAMPLE_NOW
            )
            .is_err()
        );
        assert!(
            resolve_date_range(
                DateRangePreset::Custom,
                "bad-date",
                "2026-12-01",
                SAMPLE_NOW
            )
            .is_err()
        );
    }

    #[test]
    fn block_options_include_deleted_block_fallback_names() {
        use deepwork_core::protocol::BlockDayStats;

        let mut stats = Stats::new();
        stats.insert(
            day_key(0, SAMPLE_NOW),
            DayStats {
                blocks: BTreeMap::from([
                    ("deleted-1".into(), BlockDayStats::default()),
                    ("deleted-2".into(), BlockDayStats::default()),
                    (FREEZE_SESSION_BLOCK_ID.into(), BlockDayStats::default()),
                ]),
                ..Default::default()
            },
        );
        let session_names = BTreeMap::from([("deleted-1".into(), "Old Sprint".into())]);
        let opts = build_block_options(None, &stats, &session_names);
        assert_eq!(opts[0].label, "All blocks");
        assert!(
            opts.iter()
                .any(|o| o.id.as_deref() == Some(FREEZE_SESSION_BLOCK_ID) && o.label == "Freeze")
        );
        assert!(
            opts.iter()
                .any(|o| o.id.as_deref() == Some("deleted-1") && o.label == "Old Sprint (deleted)")
        );
        assert!(opts.iter().any(
            |o| o.id.as_deref() == Some("deleted-2") && o.label == "Deleted block (deleted-2)"
        ));
    }

    #[test]
    fn typed_render_key_detects_filter_range_and_goal_changes() {
        let mut last = None;
        let base = StatsRenderKey {
            stats_version: 1,
            today: "2026-12-16".into(),
            https_filter_supported: true,
            filtering_active: false,
            can_open_settings: true,
            installed_len: 5,
            streak_goal: DEFAULT_STREAK_GOAL_MINUTES,
            block_id: None,
            start_date: "2026-12-03".into(),
            end_date: "2026-12-16".into(),
        };

        assert!(StatsRenderKey::needs_rebuild(&mut last, base.clone()));
        assert!(!StatsRenderKey::needs_rebuild(&mut last, base.clone()));

        let mut changed_goal = base.clone();
        changed_goal.streak_goal = 30;
        assert!(StatsRenderKey::needs_rebuild(
            &mut last,
            changed_goal.clone()
        ));
        assert!(!StatsRenderKey::needs_rebuild(
            &mut last,
            changed_goal.clone()
        ));

        let mut changed_block = changed_goal.clone();
        changed_block.block_id = Some("work".into());
        assert!(StatsRenderKey::needs_rebuild(
            &mut last,
            changed_block.clone()
        ));
        assert!(!StatsRenderKey::needs_rebuild(
            &mut last,
            changed_block.clone()
        ));

        let mut changed_start = changed_block.clone();
        changed_start.start_date = "2026-12-01".into();
        assert!(StatsRenderKey::needs_rebuild(
            &mut last,
            changed_start.clone()
        ));

        let mut changed_end = changed_start.clone();
        changed_end.end_date = "2026-12-15".into();
        assert!(StatsRenderKey::needs_rebuild(
            &mut last,
            changed_end.clone()
        ));
        assert!(!StatsRenderKey::needs_rebuild(&mut last, changed_end));
    }

    #[test]
    fn export_dialog_metadata_maps_format_and_data_kind() {
        use export::{ExportDataKind, ExportDialogMetadata, ExportFormat, export_dialog_metadata};

        assert_eq!(
            export_dialog_metadata(ExportDataKind::DailyStats, ExportFormat::Csv, "2026-12-16"),
            ExportDialogMetadata {
                filter_name: "CSV files",
                mime_type: "text/csv",
                pattern: "*.csv",
                default_name: "deepwork-stats-2026-12-16.csv".into(),
            }
        );
        assert_eq!(
            export_dialog_metadata(
                ExportDataKind::SessionHistory,
                ExportFormat::Csv,
                "2026-12-16",
            ),
            ExportDialogMetadata {
                filter_name: "CSV files",
                mime_type: "text/csv",
                pattern: "*.csv",
                default_name: "deepwork-sessions-2026-12-16.csv".into(),
            }
        );
        assert_eq!(
            export_dialog_metadata(ExportDataKind::DailyStats, ExportFormat::Json, "2026-12-16",),
            ExportDialogMetadata {
                filter_name: "JSON files",
                mime_type: "application/json",
                pattern: "*.json",
                default_name: "deepwork-stats-2026-12-16.json".into(),
            }
        );
        assert_eq!(
            export_dialog_metadata(
                ExportDataKind::SessionHistory,
                ExportFormat::Json,
                "2026-12-16",
            ),
            ExportDialogMetadata {
                filter_name: "JSON files",
                mime_type: "application/json",
                pattern: "*.json",
                default_name: "deepwork-sessions-2026-12-16.json".into(),
            }
        );
    }

    #[test]
    fn history_reload_key_ignores_stats_version_and_reloads_on_filter_or_reset() {
        let mut last_render = None;
        let mut last_history = None;

        let render_v1 = StatsRenderKey {
            stats_version: 1,
            today: "2026-12-16".into(),
            https_filter_supported: true,
            filtering_active: false,
            can_open_settings: true,
            installed_len: 0,
            streak_goal: DEFAULT_STREAK_GOAL_MINUTES,
            block_id: None,
            start_date: "2026-12-03".into(),
            end_date: "2026-12-16".into(),
        };
        let hist_initial = HistoryReloadKey {
            block_id: None,
            start_date: "2026-12-03".into(),
            end_date: "2026-12-16".into(),
        };

        assert!(StatsRenderKey::needs_rebuild(
            &mut last_render,
            render_v1.clone()
        ));
        assert!(HistoryReloadKey::needs_reload(
            &mut last_history,
            hist_initial.clone()
        ));

        // 30-second background poll bumps stats_version: summary/charts rebuild,
        // but Session History does NOT reload.
        let mut render_v2 = render_v1;
        render_v2.stats_version = 2;
        assert!(StatsRenderKey::needs_rebuild(&mut last_render, render_v2));
        assert!(!HistoryReloadKey::needs_reload(
            &mut last_history,
            hist_initial.clone()
        ));

        // Explicit manual Refresh clears last_history -> triggers reload.
        last_history = None;
        assert!(HistoryReloadKey::needs_reload(
            &mut last_history,
            hist_initial
        ));

        // Changing block filter or date range triggers reload.
        let hist_freeze = HistoryReloadKey {
            block_id: Some(FREEZE_SESSION_BLOCK_ID.into()),
            start_date: "2026-12-03".into(),
            end_date: "2026-12-16".into(),
        };
        assert!(HistoryReloadKey::needs_reload(
            &mut last_history,
            hist_freeze
        ));
    }

    #[test]
    fn session_export_params_forwards_search_query_for_current_filter_only() {
        use export::{
            ExportFilterContext, ExportScope, SessionExportParams, session_export_params,
        };

        let ctx = ExportFilterContext {
            block_id: Some("work".into()),
            start_date: "2026-12-01".into(),
            end_date: "2026-12-16".into(),
            dates: vec!["2026-12-16".into()],
            query: Some("  rfc draft  ".into()),
        };

        assert_eq!(
            session_export_params(ExportScope::CurrentFilter, &ctx),
            SessionExportParams {
                block_id: Some("work".into()),
                start_date: Some("2026-12-01".into()),
                end_date: Some("2026-12-16".into()),
                query: Some("rfc draft".into()),
            }
        );
        assert_eq!(
            session_export_params(ExportScope::AllHistory, &ctx),
            SessionExportParams {
                block_id: None,
                start_date: None,
                end_date: None,
                query: None,
            }
        );

        let blank_query = ExportFilterContext {
            query: Some("   ".into()),
            ..ctx
        };
        assert_eq!(
            session_export_params(ExportScope::CurrentFilter, &blank_query).query,
            None
        );
    }

    #[test]
    fn custom_date_error_targets_matching_entry() {
        assert!(!filters::is_end_date_error(
            "Start date must use YYYY-MM-DD format"
        ));
        assert!(filters::is_end_date_error(
            "End date must use YYYY-MM-DD format"
        ));
        assert!(!filters::is_end_date_error(
            "Start date must be on or before end date"
        ));
        assert!(!filters::is_end_date_error(
            "Date range cannot exceed 400 days"
        ));
        assert!(!filters::is_end_date_error("Invalid date range"));
    }

    #[test]
    fn history_status_announcement_covers_empty_singular_and_plural() {
        assert_eq!(
            history::format_history_status_announcement(0, 0),
            "No sessions match the current filter."
        );
        assert_eq!(
            history::format_history_status_announcement(1, 1),
            "Showing 1 of 1 session"
        );
        assert_eq!(
            history::format_history_status_announcement(25, 42),
            "Showing 25 of 42 sessions"
        );
    }

    #[test]
    fn note_button_labels_track_empty_and_non_empty_notes() {
        assert_eq!(history::note_action_label(""), "Add note");
        assert_eq!(history::note_action_label("Finished draft"), "Edit note");
        assert_eq!(
            history::format_note_button_a11y_label("", "Deep Work"),
            "Add note for Deep Work"
        );
        assert_eq!(
            history::format_note_button_a11y_label("Finished draft", "Deep Work"),
            "Edit note for Deep Work"
        );
    }
}
