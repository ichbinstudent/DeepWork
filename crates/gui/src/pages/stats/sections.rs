//! Summary tiles, focus chart/table, and top-blocked sections for the Statistics page.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::DEFAULT_STREAK_GOAL_MINUTES;
use deepwork_core::protocol::{DayStats, Stats};

use crate::a11y;
use crate::apps;
use crate::util::{focus_total, plural, rebuild_listbox, set_row_key};
use crate::widgets::chart::BarChart;
use crate::window::Ctx;

use super::{
    ResolvedDateRange, build_focus_bars_for_dates, build_focus_table_rows_for_dates,
    compute_streak, day_key, format_table_row_value, project_day_for_block,
    top_blocked_apps_for_dates, top_blocked_websites_for_dates, website_block_tile_display,
};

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

pub(super) struct SummaryTilesUpdate<'a> {
    pub stats: &'a Stats,
    pub resolved: &'a ResolvedDateRange,
    pub now: f64,
    pub block_id: Option<&'a str>,
    pub streak_goal: u32,
    pub https_filter_supported: bool,
    pub filtering_active: bool,
    pub can_open_settings: bool,
}

pub(super) struct SummaryTilesSection {
    container: gtk::Box,
    today: Tile,
    range_tile: gtk::Box,
    range_focus: Tile,
    streak_tile: gtk::Box,
    streak_value: gtk::Label,
    streak_subtitle: gtk::Label,
    blocked_apps_tile: gtk::Box,
    blocked_apps: Tile,
    blocked_websites_tile: gtk::Box,
    blocked_websites_value: gtk::Label,
    blocked_websites_subtitle: gtk::Label,
    open_settings_btn: gtk::Button,
}

impl SummaryTilesSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let focus_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
        let (t1, today) = tile("FOCUSED TODAY");
        let (range_tile, range_focus) = tile("LAST 14 DAYS");
        let (streak_tile, streak_value, streak_subtitle) =
            a11y::stat_tile_with_dynamic_subtitle("DAY STREAK");
        a11y::set_stat_tile_subtitle(
            &streak_tile,
            &streak_value,
            &streak_subtitle,
            Some(&format!("{DEFAULT_STREAK_GOAL_MINUTES}m+ daily focus")),
        );
        for t in [t1, range_tile.clone(), streak_tile.clone()] {
            focus_tiles.append(&t);
        }

        let blocked_tiles = gtk::Box::builder().spacing(12).homogeneous(true).build();
        let (blocked_apps_tile, blocked_apps) = tile("APPS STOPPED (14D)");
        let (blocked_websites_tile, blocked_websites_value, blocked_websites_subtitle) =
            a11y::stat_tile_with_dynamic_subtitle("WEBSITES BLOCKED (14D)");
        let open_settings_btn = gtk::Button::builder()
            .label("Open Settings")
            .halign(gtk::Align::Start)
            .margin_top(6)
            .visible(false)
            .build();
        {
            let ctx = ctx.clone();
            open_settings_btn.connect_clicked(move |_| ctx.go_settings_tab("protection"));
        }
        blocked_websites_tile.append(&open_settings_btn);
        blocked_tiles.append(&blocked_apps_tile);
        blocked_tiles.append(&blocked_websites_tile);
        container.append(&focus_tiles);
        container.append(&blocked_tiles);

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

        Self {
            container,
            today,
            range_tile,
            range_focus,
            streak_tile,
            streak_value,
            streak_subtitle,
            blocked_apps_tile,
            blocked_apps,
            blocked_websites_tile,
            blocked_websites_value,
            blocked_websites_subtitle,
            open_settings_btn,
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.container
    }

    pub(super) fn update(&self, input: &SummaryTilesUpdate<'_>) {
        let get = |k: &str| {
            input
                .stats
                .get(k)
                .map(|d| project_day_for_block(d, input.block_id))
                .unwrap_or_default()
        };

        self.today
            .value
            .set_label(&focus_total(get(&day_key(0, input.now)).focus_seconds));

        set_tile_title(&self.range_tile, &input.resolved.tile_title);
        let range_days: Vec<DayStats> = input.resolved.dates.iter().map(|k| get(k)).collect();
        self.range_focus.value.set_label(&focus_total(
            range_days.iter().map(|d| d.focus_seconds).sum(),
        ));

        let streak_days = compute_streak(input.stats, input.now, input.block_id, input.streak_goal);
        self.streak_value.set_label(&streak_days.to_string());
        a11y::set_stat_tile_subtitle(
            &self.streak_tile,
            &self.streak_value,
            &self.streak_subtitle,
            Some(&format!("{}m+ daily focus", input.streak_goal)),
        );

        set_tile_title(
            &self.blocked_apps_tile,
            &format!("APPS STOPPED ({})", input.resolved.short_label),
        );
        self.blocked_apps.value.set_label(
            &range_days
                .iter()
                .map(|d| d.blocked_apps)
                .sum::<u32>()
                .to_string(),
        );

        set_tile_title(
            &self.blocked_websites_tile,
            &format!("WEBSITES BLOCKED ({})", input.resolved.short_label),
        );
        let websites_total: u32 = range_days.iter().map(|d| d.blocked_websites).sum();
        let tile_display = website_block_tile_display(
            input.https_filter_supported,
            input.filtering_active,
            websites_total,
            input.can_open_settings,
        );
        self.blocked_websites_tile.set_visible(tile_display.visible);
        if tile_display.visible {
            self.blocked_websites_value.set_label(&tile_display.value);
            a11y::set_stat_tile_subtitle(
                &self.blocked_websites_tile,
                &self.blocked_websites_value,
                &self.blocked_websites_subtitle,
                tile_display.subtitle,
            );
            self.open_settings_btn
                .set_visible(tile_display.show_open_settings);
        }
    }
}

pub(super) struct FocusChartSection {
    card: gtk::Box,
    heading: gtk::Label,
    chart: BarChart,
    table_list: gtk::ListBox,
    table_expander_label: gtk::Label,
    table_expander: gtk::Expander,
}

impl FocusChartSection {
    pub(super) fn new() -> Self {
        let chart = BarChart::new();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        card.add_css_class("chart-card");
        let heading = a11y::heading_label("Focus time, last 14 days", 2, "heading");
        heading.set_xalign(0.0);
        heading.set_wrap(true);
        heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        a11y::label_container(&card, gtk::AccessibleRole::Group, &heading);
        a11y::set_labelled_by(&chart.area, &[heading.upcast_ref()]);
        card.append(&heading);
        card.append(&chart.area);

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
        card.append(&table_expander);

        Self {
            card,
            heading,
            chart,
            table_list,
            table_expander_label,
            table_expander,
        }
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.card
    }

    pub(super) fn update(
        &self,
        stats: &Stats,
        resolved: &ResolvedDateRange,
        now: f64,
        block_id: Option<&str>,
        filtering_active: bool,
        fallback_focus: &gtk::Widget,
    ) {
        self.heading
            .set_label(&format!("Focus time, {}", resolved.range_label));
        self.table_expander_label.set_label(&format!(
            "Daily focus data ({})",
            plural(resolved.dates.len(), "day", "days")
        ));

        self.chart.set(build_focus_bars_for_dates(
            stats,
            &resolved.dates,
            now,
            block_id,
        ));

        rebuild_listbox(
            &self.table_list,
            &[self.table_expander.upcast_ref(), fallback_focus],
            |list| {
                for row_data in
                    build_focus_table_rows_for_dates(stats, &resolved.dates, now, block_id)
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
    }
}

pub(super) struct TopBlockedSection {
    websites_group: adw::PreferencesGroup,
    websites_list: gtk::ListBox,
    apps_group: adw::PreferencesGroup,
    apps_list: gtk::ListBox,
}

impl TopBlockedSection {
    pub(super) fn new() -> Self {
        let websites_group = adw::PreferencesGroup::builder()
            .title("Most blocked websites")
            .description("Times a blocked website was stopped in the selected range")
            .build();
        let websites_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        websites_list.add_css_class("boxed-list");
        a11y::set_label(&websites_list, "Most blocked websites");
        websites_group.add(&websites_list);

        let apps_group = adw::PreferencesGroup::builder()
            .title("Most blocked apps")
            .description("Times an app was closed in the selected range")
            .build();
        let apps_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        apps_list.add_css_class("boxed-list");
        a11y::set_label(&apps_list, "Most blocked apps");
        apps_group.add(&apps_list);

        Self {
            websites_group,
            websites_list,
            apps_group,
            apps_list,
        }
    }

    pub(super) fn websites_widget(&self) -> &adw::PreferencesGroup {
        &self.websites_group
    }

    pub(super) fn apps_widget(&self) -> &adw::PreferencesGroup {
        &self.apps_group
    }

    pub(super) fn apps_list_weak(&self) -> gtk::glib::WeakRef<gtk::ListBox> {
        self.apps_list.downgrade()
    }

    pub(super) fn update(
        &self,
        stats: &Stats,
        resolved: &ResolvedDateRange,
        block_id: Option<&str>,
        installed: &[apps::AppEntry],
        fallback_focus: &gtk::Widget,
    ) {
        self.websites_group.set_description(Some(&format!(
            "Times a blocked website was stopped ({})",
            resolved.range_label
        )));
        let websites = top_blocked_websites_for_dates(stats, &resolved.dates, block_id, 8);
        rebuild_listbox(&self.websites_list, &[fallback_focus], |list| {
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
            self.websites_group.set_visible(!websites.is_empty());
        });

        self.apps_group.set_description(Some(&format!(
            "Times an app was closed ({})",
            resolved.range_label
        )));
        let top_apps = top_blocked_apps_for_dates(stats, &resolved.dates, block_id, 8);
        rebuild_listbox(&self.apps_list, &[fallback_focus], |list| {
            for (app, n) in &top_apps {
                let (name, icon) = apps::describe_rule(app, installed);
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
            self.apps_group.set_visible(!top_apps.is_empty());
        });
    }
}
