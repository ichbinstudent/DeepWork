//! The sections of the Statistics page: each one's widget, and what updates it.

use gtk::pango::WrapMode;
use gtk::{AccessibleRole, Align, Orientation};
use std::rc::Rc;

use adw::prelude::*;

use super::{View, top};
use crate::a11y::{self, StatTile};
use crate::apps;
use crate::util::{
    boxed_list, decorative_gicon, focus_total, hbox, plural, rebuild_listbox, set_row_key, vbox,
    wrap_label,
};
use crate::widgets::chart::BarChart;
use crate::window::Ctx;

/// How many websites were blocked, and an explanation. Only the filter for all
/// web traffic counts them. `None` where there's no such filter.
pub(super) fn blocked_websites(
    countable: bool,
    counted: bool,
    count: u32,
) -> Option<(String, Option<&'static str>)> {
    if counted {
        Some((count.to_string(), None))
    } else if count > 0 {
        Some((
            count.to_string(),
            Some("Live counting is off · past filtered sessions only"),
        ))
    } else {
        countable.then(|| {
            (
                "Off".into(),
                Some("Counting requires Filter all web traffic"),
            )
        })
    }
}

pub(super) fn tiles(ctx: &Rc<Ctx>) -> (gtk::Box, impl Fn(&View) + use<>) {
    let [today, focus, streak, apps, websites] =
        ["FOCUSED TODAY", "", "DAY STREAK", "", ""].map(StatTile::new);
    let settings = gtk::Button::builder()
        .label("Open Settings")
        .halign(Align::Start)
        .margin_top(6)
        .build();
    settings.connect_clicked(with!([ctx], move |_| ctx.go_settings_tab("protection")));
    websites.widget.append(&settings);

    let container = vbox(12).build();
    for tiles in [&[&today, &focus, &streak][..], &[&apps, &websites]] {
        let row = hbox(12).homogeneous(true).build();
        tiles.iter().for_each(|tile| row.append(&tile.widget));
        ctx.when_narrow(&row, "orientation", Orientation::Vertical);
        container.append(&row);
    }
    let update = move |view: &View| {
        let days = || view.days.iter().map(|day| &day.stats);
        let short = &view.range.short;
        today.value.set_label(&focus_total(view.today));
        focus.title.set_label(&view.range.tile_title);
        focus
            .value
            .set_label(&focus_total(days().map(|d| d.focus_seconds).sum()));
        streak.value.set_label(&view.streak.to_string());
        streak.set_subtitle(Some(&format!("{}m+ daily focus", view.streak_goal)));
        apps.title.set_label(&format!("APPS STOPPED ({short})"));
        apps.value
            .set_label(&days().map(|d| d.blocked_apps).sum::<u32>().to_string());
        websites
            .title
            .set_label(&format!("WEBSITES BLOCKED ({short})"));
        let blocked = days().map(|d| d.blocked_websites).sum();
        let blocked = blocked_websites(view.countable, view.counted, blocked);
        websites.widget.set_visible(blocked.is_some());
        if let Some((value, subtitle)) = blocked {
            settings.set_visible(value == "Off");
            websites.value.set_label(&value);
            websites.set_subtitle(subtitle);
        }
    };
    (container, update)
}

/// The focus time of each day, as a chart and a table.
pub(super) fn focus_chart(fallback: &gtk::Button) -> (gtk::Box, impl Fn(&View) + use<>) {
    let card = vbox(12).css_classes(["chart-card"]).build();
    let heading = a11y::heading_label("", 2, "heading");
    heading.set_xalign(0.0);
    heading.set_wrap(true);
    heading.set_wrap_mode(WrapMode::WordChar);
    a11y::label_container(&card, AccessibleRole::Group, &heading);
    let chart = BarChart::new();
    a11y::set_labelled_by(&chart.area, &[heading.upcast_ref()]);

    let list = boxed_list("Daily focus time");
    list.set_margin_top(8);
    let label = wrap_label("").build();
    let table = gtk::Expander::builder()
        .label_widget(&label)
        .child(&list)
        .build();
    // While the table is closed, the list isn't part of the window, but GTK would still try to give
    // it the focus.
    table
        .bind_property("expanded", &list, "visible")
        .sync_create()
        .build();
    a11y::set_details(&chart.area, &[table.upcast_ref()]);
    append!(card; heading, chart.area, table);

    let update = with!([fallback], move |view: &View| {
        heading.set_label(&format!("Focus time, {}", view.range.label));
        label.set_label(&format!(
            "Daily focus data ({})",
            plural(view.days.len(), "day", "days")
        ));
        chart.set(view.days.iter().map(|day| day.bar()).collect());
        rebuild_listbox(&list, &widgets![table, fallback], |list| {
            for day in &view.days {
                let row = adw::ActionRow::builder()
                    .title(day.name())
                    .subtitle(&day.date)
                    .build();
                set_row_key(&row, &day.date);
                let value = gtk::Label::builder()
                    .label(day.summary(view.counted))
                    .valign(Align::Center)
                    .css_classes(["numeric", "muted-text"]);
                row.add_suffix(&value.build());
                list.append(&row);
            }
        });
    });
    (card, update)
}

/// The most blocked apps or websites.
pub(super) fn top_blocked(
    apps: bool,
    fallback: &gtk::Button,
) -> (adw::PreferencesGroup, impl Fn(&View) + use<>) {
    let (title, description) = if apps {
        ("Most blocked apps", "Times an app was closed")
    } else {
        (
            "Most blocked websites",
            "Times a blocked website was stopped",
        )
    };
    let group = adw::PreferencesGroup::builder().title(title).build();
    let list = boxed_list(title);
    group.add(&list);
    let update = with!([group, fallback], move |view: &View| {
        group.set_description(Some(&format!("{description} ({})", view.range.label)));
        let items = top(
            &view.days,
            |day| if apps { &day.apps } else { &day.websites },
        );
        rebuild_listbox(&list, &widgets![fallback], |list| {
            for (item, count) in &items {
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(item)
                    .build();
                set_row_key(&row, item);
                if apps {
                    let (name, icon) = apps::describe_rule(item, view.installed);
                    if name != *item {
                        row.set_title(&name);
                        row.set_subtitle(item);
                    }
                    row.add_prefix(&decorative_gicon(
                        icon.as_ref(),
                        "application-x-executable-symbolic",
                        24,
                    ));
                }
                let times = plural(*count as usize, "time", "times");
                row.add_suffix(&a11y::labeled_pill(
                    &count.to_string(),
                    "",
                    &format!("Blocked {times}"),
                ));
                list.append(&row);
            }
            group.set_visible(!items.is_empty());
        });
    });
    (group, update)
}
