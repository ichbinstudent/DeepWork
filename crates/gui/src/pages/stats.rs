//! "Statistics" page.

use std::cell::{Cell, RefCell};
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
use crate::util::{
    AsyncFocusGuard, icon_button_labeled, plural, rebuild_listbox, set_row_key, short_duration,
};
use crate::widgets::chart::{Bar, BarChart};
use crate::window::Ctx;

mod export;
mod history;

use export::{ExportFilterContext, show_export_dialog};
use history::SessionHistorySection;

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

fn set_tile_title(container: &gtk::Box, text: &str) {
    if let Some(label) = container.first_child().and_downcast::<gtk::Label>() {
        label.set_label(text);
    }
}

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

    fn from_index(idx: u32) -> Self {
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

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatsRenderKey {
    pub stats_version: u64,
    pub today: String,
    pub https_filter_supported: bool,
    pub filtering_active: bool,
    pub can_open_settings: bool,
    pub installed_len: usize,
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

    // Filter controls: block selector + date range preset + optional custom dates.
    let filter_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let filter_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .build();

    let block_model = gtk::StringList::new(&["All blocks"]);
    let block_dropdown = gtk::DropDown::builder()
        .model(&block_model)
        .selected(0)
        .hexpand(true)
        .build();
    a11y::set_label(&block_dropdown, "Filter by block");

    let range_model = gtk::StringList::new(&[
        "Last 7 days",
        "Last 14 days",
        "Last 30 days",
        "Last 90 days",
        "Last 365 days",
        "Custom range",
    ]);
    let range_dropdown = gtk::DropDown::builder()
        .model(&range_model)
        .selected(1) // Default: Last 14 days
        .build();
    a11y::set_label(&range_dropdown, "Date range");

    filter_row.append(&block_dropdown);
    filter_row.append(&range_dropdown);
    ctx.narrow.add_setter(
        &filter_row,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    ctx.compact.add_setter(
        &filter_row,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    filter_box.append(&filter_row);

    let now_init = deepwork_core::now();
    let custom_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .visible(false)
        .build();
    let start_entry = gtk::Entry::builder()
        .text(day_key(13, now_init))
        .placeholder_text("YYYY-MM-DD")
        .width_chars(12)
        .build();
    a11y::set_label(&start_entry, "Start date (YYYY-MM-DD)");
    let to_label = gtk::Label::builder()
        .label("to")
        .css_classes(["muted-text"])
        .build();
    let end_entry = gtk::Entry::builder()
        .text(day_key(0, now_init))
        .placeholder_text("YYYY-MM-DD")
        .width_chars(12)
        .build();
    a11y::set_label(&end_entry, "End date (YYYY-MM-DD)");
    let apply_custom_btn = gtk::Button::builder()
        .label("Apply")
        .css_classes(["suggested-action"])
        .build();
    custom_row.append(&start_entry);
    custom_row.append(&to_label);
    custom_row.append(&end_entry);
    custom_row.append(&apply_custom_btn);
    filter_box.append(&custom_row);

    let range_error = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["error", "caption"])
        .visible(false)
        .build();
    filter_box.append(&range_error);
    content.append(&filter_box);

    // Focus tiles on the first row, blocking tiles on the second.
    let tiles = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let focus_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let (t1, today) = tile("FOCUSED TODAY");
    let (t2, range_focus) = tile("LAST 14 DAYS");
    let (t3, streak_value, streak_subtitle) = a11y::stat_tile_with_dynamic_subtitle("DAY STREAK");
    a11y::set_stat_tile_subtitle(
        &t3,
        &streak_value,
        &streak_subtitle,
        Some(&format!("{DEFAULT_STREAK_GOAL_MINUTES}m+ daily focus")),
    );
    for t in [t1, t2.clone(), t3.clone()] {
        focus_tiles.append(&t);
    }
    let blocked_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let (t4, blocked_apps) = tile("APPS STOPPED (14D)");
    let (t5, blocked_websites_value, blocked_websites_subtitle) =
        a11y::stat_tile_with_dynamic_subtitle("WEBSITES BLOCKED (14D)");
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
    a11y::set_label(&table_list, "Daily focus time");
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
        .description("Times a blocked website was stopped in the selected range")
        .build();
    let top_websites_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    top_websites_list.add_css_class("boxed-list");
    top_websites.add(&top_websites_list);
    content.append(&top_websites);

    let top = adw::PreferencesGroup::builder()
        .title("Most blocked apps")
        .description("Times an app was closed in the selected range")
        .build();
    let top_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    top_list.add_css_class("boxed-list");
    top.add(&top_list);
    content.append(&top);

    let history_section = SessionHistorySection::new(ctx);
    content.append(history_section.widget());

    // Reactive filter & render state.
    let installed: Rc<RefCell<Vec<apps::AppEntry>>> = Rc::default();
    let block_options: Rc<RefCell<Vec<BlockOption>>> = Rc::new(RefCell::new(vec![BlockOption {
        id: None,
        label: "All blocks".into(),
    }]));
    let selected_block_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let selected_preset: Rc<Cell<DateRangePreset>> = Rc::new(Cell::new(DateRangePreset::Days14));
    let applied_custom: Rc<RefCell<(String, String)>> =
        Rc::new(RefCell::new((day_key(13, now_init), day_key(0, now_init))));
    let session_names: Rc<RefCell<BTreeMap<String, String>>> = Rc::default();
    let syncing_blocks: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let last_filter_sig: Rc<RefCell<String>> = Rc::default();
    type HistoryReloadKey = (Option<String>, String, String, u64);
    let last_history_key: Rc<RefCell<Option<HistoryReloadKey>>> = Rc::default();

    let update: Rc<dyn Fn()> = {
        let ctx = ctx.clone();
        let refresh = refresh.clone();
        let installed = installed.clone();
        let block_model = block_model.clone();
        let block_dropdown = block_dropdown.clone();
        let block_options = block_options.clone();
        let selected_block_id = selected_block_id.clone();
        let selected_preset = selected_preset.clone();
        let applied_custom = applied_custom.clone();
        let session_names = session_names.clone();
        let syncing_blocks = syncing_blocks.clone();
        let last_filter_sig = last_filter_sig.clone();
        let last_history_key = last_history_key.clone();
        let history_section = history_section.clone();
        let range_error = range_error.clone();
        let t2 = t2.clone();
        let t3 = t3.clone();
        let streak_value = streak_value.clone();
        let streak_subtitle = streak_subtitle.clone();
        let t4 = t4.clone();
        let t5 = t5.clone();
        let blocked_websites_value = blocked_websites_value.clone();
        let blocked_websites_subtitle = blocked_websites_subtitle.clone();
        let open_settings_btn = open_settings_btn.clone();
        let chart_heading = chart_heading.clone();
        let table_expander_label = table_expander_label.clone();
        let top_websites = top_websites.clone();
        let top = top.clone();
        let top_list = top_list.clone();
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

            // Sync block dropdown options if blocks or historical IDs changed.
            let new_opts = build_block_options(status.as_deref(), &stats, &session_names.borrow());
            if *block_options.borrow() != new_opts {
                syncing_blocks.set(true);
                let cur_id = selected_block_id.borrow().clone();
                let labels: Vec<&str> = new_opts.iter().map(|o| o.label.as_str()).collect();
                let n = block_model.n_items();
                block_model.splice(0, n, &labels);
                let sel_idx = new_opts.iter().position(|o| o.id == cur_id).unwrap_or(0);
                if sel_idx == 0 && cur_id.is_some() {
                    *selected_block_id.borrow_mut() = None;
                }
                block_dropdown.set_selected(sel_idx as u32);
                *block_options.borrow_mut() = new_opts;
                syncing_blocks.set(false);
            }

            let (c_start, c_end) = applied_custom.borrow().clone();
            let resolved = match resolve_date_range(selected_preset.get(), &c_start, &c_end, now) {
                Ok(r) => {
                    range_error.set_visible(false);
                    r
                }
                Err(msg) => {
                    range_error.set_label(msg);
                    range_error.set_visible(true);
                    resolve_date_range(DateRangePreset::Days14, "", "", now).unwrap()
                }
            };

            let block_id_owned = selected_block_id.borrow().clone();
            let block_id = block_id_owned.as_deref();
            let installed_ref = installed.borrow();

            let sig = format!(
                "{stats_version}|{}|{https_filter_supported}|{filtering_active}|{can_open_settings}|{}|{streak_goal}|{:?}|{}|{}",
                today_key(now),
                installed_ref.len(),
                block_id,
                resolved.start_date,
                resolved.end_date,
            );
            if *last_filter_sig.borrow() == sig {
                return;
            }
            *last_filter_sig.borrow_mut() = sig;

            // Reload session history when filter or stats version changes.
            let hist_key = (
                block_id_owned.clone(),
                resolved.start_date.clone(),
                resolved.end_date.clone(),
                stats_version,
            );
            if last_history_key.borrow().as_ref() != Some(&hist_key) {
                *last_history_key.borrow_mut() = Some(hist_key);
                history_section.reload(
                    block_id_owned.clone(),
                    Some(resolved.start_date.clone()),
                    Some(resolved.end_date.clone()),
                );
            }

            let get = |k: &str| {
                stats
                    .get(k)
                    .map(|d| project_day_for_block(d, block_id))
                    .unwrap_or_default()
            };

            today
                .value
                .set_label(&short_duration(get(&day_key(0, now)).focus_seconds));

            set_tile_title(&t2, &resolved.tile_title);
            let range_days: Vec<DayStats> = resolved.dates.iter().map(|k| get(k)).collect();
            range_focus.value.set_label(&short_duration(
                range_days.iter().map(|d| d.focus_seconds).sum(),
            ));

            let streak_days = compute_streak(&stats, now, block_id, streak_goal);
            streak_value.set_label(&streak_days.to_string());
            a11y::set_stat_tile_subtitle(
                &t3,
                &streak_value,
                &streak_subtitle,
                Some(&format!("{streak_goal}m+ daily focus")),
            );

            set_tile_title(&t4, &format!("APPS STOPPED ({})", resolved.short_label));
            blocked_apps.value.set_label(
                &range_days
                    .iter()
                    .map(|d| d.blocked_apps)
                    .sum::<u32>()
                    .to_string(),
            );

            set_tile_title(&t5, &format!("WEBSITES BLOCKED ({})", resolved.short_label));
            let websites_total: u32 = range_days.iter().map(|d| d.blocked_websites).sum();
            let tile_display = website_block_tile_display(
                https_filter_supported,
                filtering_active,
                websites_total,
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

            chart_heading.set_label(&format!("Focus time, {}", resolved.range_label));
            table_expander_label.set_label(&format!(
                "Daily focus data ({})",
                plural(resolved.dates.len(), "day", "days")
            ));

            chart.set(build_focus_bars_for_dates(
                &stats,
                &resolved.dates,
                now,
                block_id,
            ));

            rebuild_listbox(
                &table_list,
                &[table_expander.upcast_ref(), refresh.upcast_ref()],
                |list| {
                    for row_data in
                        build_focus_table_rows_for_dates(&stats, &resolved.dates, now, block_id)
                    {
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

            top_websites.set_description(Some(&format!(
                "Times a blocked website was stopped ({})",
                resolved.range_label
            )));
            let websites = top_blocked_websites_for_dates(&stats, &resolved.dates, block_id, 8);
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

            top.set_description(Some(&format!(
                "Times an app was closed ({})",
                resolved.range_label
            )));
            let top_apps = top_blocked_apps_for_dates(&stats, &resolved.dates, block_id, 8);
            rebuild_listbox(&top_list, &[refresh.upcast_ref()], |list| {
                for (app, n) in &top_apps {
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

    // Learn deleted block names from loaded session history records.
    {
        let session_names = session_names.clone();
        let update = update.clone();
        history_section.set_on_loaded(move |sessions: &[SessionRecord]| {
            let mut changed = false;
            {
                let mut map = session_names.borrow_mut();
                for s in sessions {
                    if !s.block_name.trim().is_empty() && !map.contains_key(&s.block_id) {
                        map.insert(s.block_id.clone(), s.block_name.clone());
                        changed = true;
                    }
                }
            }
            if changed {
                update();
            }
        });
    }

    // Wire filter controls.
    {
        let block_options = block_options.clone();
        let selected_block_id = selected_block_id.clone();
        let syncing_blocks = syncing_blocks.clone();
        let update = update.clone();
        block_dropdown.connect_selected_notify(move |dd| {
            if syncing_blocks.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let next_id = block_options.borrow().get(idx).and_then(|o| o.id.clone());
            *selected_block_id.borrow_mut() = next_id;
            update();
        });
    }
    {
        let selected_preset = selected_preset.clone();
        let custom_row = custom_row.clone();
        let range_error = range_error.clone();
        let update = update.clone();
        range_dropdown.connect_selected_notify(move |dd| {
            let preset = DateRangePreset::from_index(dd.selected());
            selected_preset.set(preset);
            custom_row.set_visible(preset == DateRangePreset::Custom);
            if preset != DateRangePreset::Custom {
                range_error.set_visible(false);
            }
            update();
        });
    }
    {
        let start_entry_c = start_entry.clone();
        let end_entry_c = end_entry.clone();
        let applied_custom = applied_custom.clone();
        let range_error = range_error.clone();
        let update = update.clone();
        let apply = Rc::new(move || {
            let s = start_entry_c.text().trim().to_string();
            let e = end_entry_c.text().trim().to_string();
            match resolve_date_range(DateRangePreset::Custom, &s, &e, deepwork_core::now()) {
                Ok(_) => {
                    range_error.set_visible(false);
                    *applied_custom.borrow_mut() = (s, e);
                    update();
                }
                Err(msg) => {
                    range_error.set_label(msg);
                    range_error.set_visible(true);
                }
            }
        });
        {
            let apply = apply.clone();
            apply_custom_btn.connect_clicked(move |_| apply());
        }
        {
            let apply = apply.clone();
            start_entry.connect_activate(move |_| apply());
        }
        end_entry.connect_activate(move |_| apply());
    }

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
        let last_filter_sig = last_filter_sig.clone();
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
            last_filter_sig.borrow_mut().clear();
            update();
        });
    }
    {
        let ctx = ctx.clone();
        let selected_block_id = selected_block_id.clone();
        let selected_preset = selected_preset.clone();
        let applied_custom = applied_custom.clone();
        export.connect_clicked(move |_| {
            let now = deepwork_core::now();
            let (c_start, c_end) = applied_custom.borrow().clone();
            let resolved = resolve_date_range(selected_preset.get(), &c_start, &c_end, now)
                .unwrap_or_else(|_| {
                    resolve_date_range(DateRangePreset::Days14, "", "", now).unwrap()
                });
            show_export_dialog(
                &ctx,
                ExportFilterContext {
                    block_id: selected_block_id.borrow().clone(),
                    start_date: resolved.start_date,
                    end_date: resolved.end_date,
                    dates: resolved.dates,
                },
            );
        });
    }
    {
        let ctx = ctx.clone();
        let last_history_key = last_history_key.clone();
        let last_filter_sig = last_filter_sig.clone();
        let update = update.clone();
        refresh.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            btn.set_sensitive(false);
            let btn = btn.clone();
            let ctx2 = ctx.clone();
            let last_history_key = last_history_key.clone();
            let last_filter_sig = last_filter_sig.clone();
            let update = update.clone();
            ctx.store.refresh_stats_then(move |res| {
                btn.set_sensitive(true);
                focus_guard.restore();
                match res {
                    Ok(()) => {
                        *last_history_key.borrow_mut() = None;
                        last_filter_sig.borrow_mut().clear();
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

        let sessions = vec![SessionRecord {
            id: "1".into(),
            block_id: "b1".into(),
            block_name: "=EVIL(\"x\")".into(),
            trigger: SessionTrigger::Manual,
            start_ts: SAMPLE_NOW,
            end_ts: Some(SAMPLE_NOW + 1800.0),
            focus_seconds: 1800.0,
            blocked_count: 3,
            note: "+note, with \"quotes\"".into(),
        }];
        let csv = format_sessions_csv(&sessions);
        assert!(csv.starts_with("id,block_id,block_name,trigger,start_time,end_time,focus_seconds,blocked_count,note\r\n"));
        assert!(csv.contains("\"'=EVIL(\"\"x\"\")\""));
        assert!(csv.contains("\"'+note, with \"\"quotes\"\"\""));

        let mut stats = Stats::new();
        stats.insert("2026-12-16".into(), day_with_focus(900.0));
        let daily_csv = format_daily_stats_csv(&stats, Some(&["2026-12-16".into()]));
        assert!(daily_csv.contains("2026-12-16,900.0,15.00,0,0\r\n"));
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
}
