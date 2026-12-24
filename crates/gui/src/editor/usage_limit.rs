//! Periodic usage limit controls and live rule-aware meterability feedback.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{
    BlockConfig, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, classify_usage_limit_meterability,
};
use deepwork_core::protocol::Capabilities;

use super::{Editor, group};
use crate::util::{decorative_icon, short_duration};

const PRESET_PERIODS: &[(u32, &str)] = &[
    (30, "Every 30 minutes"),
    (60, "Every hour"),
    (120, "Every 2 hours"),
    (240, "Every 4 hours"),
    (360, "Every 6 hours"),
    (720, "Every 12 hours"),
    (DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, "Every day"),
    (10_080, "Every week"),
];

fn period_options_for(initial_period: u32) -> (Vec<u32>, Vec<String>, u32) {
    let mut values: Vec<u32> = PRESET_PERIODS.iter().map(|(m, _)| *m).collect();
    let mut labels: Vec<String> = PRESET_PERIODS
        .iter()
        .map(|(_, label)| (*label).to_string())
        .collect();
    let selected = if let Some(idx) = values.iter().position(|&m| m == initial_period) {
        idx as u32
    } else {
        values.push(initial_period);
        labels.push(format!(
            "Every {}",
            short_duration(initial_period as f64 * 60.0)
        ));
        (values.len() - 1) as u32
    };
    (values, labels, selected)
}

fn limit_minutes_subtitle(period_minutes: u32) -> &'static str {
    if period_minutes == DEFAULT_USAGE_LIMIT_PERIOD_MINUTES {
        "Blocks until midnight once active usage reaches this limit"
    } else {
        "Blocks for the rest of the current period once active usage reaches this limit"
    }
}

pub(super) struct UsageLimitControls {
    group: adw::PreferencesGroup,
    usage_switch: adw::SwitchRow,
    usage_minutes: adw::SpinRow,
    usage_period: adw::ComboRow,
    period_values: Vec<u32>,
    usage_notice: adw::ActionRow,
    notice_icon: gtk::Image,
}

impl UsageLimitControls {
    pub(super) fn new(cfg: &BlockConfig, caps: &Capabilities) -> Self {
        let can_apps = caps.apps && caps.usage_limit_apps;
        let can_websites = caps.https_filter && caps.usage_limit_websites;
        let usage_active = cfg.usage_limit_enabled && cfg.usage_limit_minutes > 0;
        let initial_period = cfg.effective_usage_limit_period_minutes();
        let (period_values, period_labels, selected_period) = period_options_for(initial_period);
        let usage_subtitle = if can_apps && can_websites {
            "Automatically block this list after this many minutes of app or website use"
                .to_string()
        } else if can_apps {
            format!(
                "Automatically block this list after this many minutes of app use on {}",
                caps.os
            )
        } else if can_websites {
            format!(
                "Automatically block this list after this many minutes of website use on {}",
                caps.os
            )
        } else {
            format!("Automatic usage limits aren't available on {} yet", caps.os)
        };

        let usage_switch = adw::SwitchRow::builder()
            .title("Daily usage limit")
            .subtitle(&usage_subtitle)
            .use_markup(false)
            .active(usage_active)
            .sensitive(can_apps || can_websites || usage_active)
            .build();

        let usage_minutes = adw::SpinRow::with_range(1.0, initial_period as f64, 5.0);
        usage_minutes.set_title("Daily limit (minutes)");
        usage_minutes.set_subtitle(limit_minutes_subtitle(initial_period));
        usage_minutes.set_value(if cfg.usage_limit_minutes > 0 {
            cfg.usage_limit_minutes.min(initial_period)
        } else {
            30u32.min(initial_period)
        } as f64);
        usage_minutes.set_visible(usage_active);

        let label_refs: Vec<&str> = period_labels.iter().map(String::as_str).collect();
        let usage_period = adw::ComboRow::builder()
            .title("Reset period")
            .subtitle("Fixed local-time window after which the usage quota resets")
            .model(&gtk::StringList::new(&label_refs))
            .selected(selected_period)
            .visible(usage_active)
            .build();

        let notice_icon = decorative_icon("dialog-information-symbolic");
        let usage_notice = adw::ActionRow::builder()
            .use_markup(false)
            .activatable(false)
            .visible(false)
            .build();
        usage_notice.add_prefix(&notice_icon);

        let grp = group("Daily usage limit", "");
        grp.add(&usage_switch);
        grp.add(&usage_minutes);
        grp.add(&usage_notice);
        grp.add(&usage_period);

        Self {
            group: grp,
            usage_switch,
            usage_minutes,
            usage_period,
            period_values,
            usage_notice,
            notice_icon,
        }
    }
}

pub(super) fn build_usage_limit_group(ed: &Rc<Editor>) -> adw::PreferencesGroup {
    let (original, locked) = {
        let draft = ed.draft.borrow();
        (draft.original.clone(), draft.locked)
    };
    let usage_switch = ed.usage_limit.usage_switch.clone();
    let usage_minutes = ed.usage_limit.usage_minutes.clone();
    let usage_period = ed.usage_limit.usage_period.clone();
    let locked_usage = locked && original.usage_limit_enabled && original.usage_limit_minutes > 0;
    let locked_max_minutes = original.usage_limit_minutes;

    let sync_usage = {
        let (ed, usage_switch, usage_minutes, usage_period) = (
            ed.clone(),
            usage_switch.clone(),
            usage_minutes.clone(),
            usage_period.clone(),
        );
        move || {
            let active = usage_switch.is_active();
            let period = ed
                .usage_limit
                .period_values
                .get(usage_period.selected() as usize)
                .copied()
                .unwrap_or(DEFAULT_USAGE_LIMIT_PERIOD_MINUTES);
            let upper = if locked_usage {
                locked_max_minutes.min(period)
            } else {
                period
            };
            usage_minutes.adjustment().set_upper(upper.max(1) as f64);
            if usage_minutes.value() > upper.max(1) as f64 {
                usage_minutes.set_value(upper.max(1) as f64);
            }
            usage_minutes.set_subtitle(limit_minutes_subtitle(period));
            usage_minutes.set_visible(active);
            usage_period.set_visible(active);

            let mut draft = ed.draft.borrow_mut();
            let c = &mut draft.config;
            c.usage_limit_period_minutes = period;
            if active {
                c.usage_limit_enabled = true;
                c.usage_limit_minutes = (usage_minutes.value() as u32).clamp(1, period);
            } else {
                c.usage_limit_enabled = false;
                c.usage_limit_minutes = 0;
            }
        }
    };
    {
        let f = sync_usage.clone();
        usage_switch.connect_active_notify(move |_| f());
    }
    {
        let f = sync_usage.clone();
        usage_minutes.connect_value_notify(move |_| f());
    }
    usage_period.connect_selected_notify(move |_| sync_usage());

    if locked_usage {
        usage_switch.set_sensitive(false);
        usage_period.set_sensitive(false);
        usage_minutes
            .adjustment()
            .set_upper(original.usage_limit_minutes as f64);
    }

    refresh_usage_limit(ed);
    ed.usage_limit.group.clone()
}

pub(super) fn refresh_usage_limit(ed: &Editor) {
    let custom_lists = ed.ctx.store.custom_lists();
    let caps = ed.ctx.store.capabilities();
    let (meterability, preserved_existing, locked_usage) = {
        let draft = ed.draft.borrow();
        let meterability = classify_usage_limit_meterability(&draft.config, &custom_lists, &caps);
        let preserved =
            draft.original.usage_limit_enabled && draft.original.usage_limit_minutes > 0;
        (meterability, preserved, draft.locked && preserved)
    };

    let controls = &ed.usage_limit;
    let switch = &controls.usage_switch;
    let minutes = &controls.usage_minutes;
    let period = &controls.usage_period;
    let notice = &controls.usage_notice;
    let icon = &controls.notice_icon;

    if !meterability.has_meterable_rules() && !preserved_existing && switch.is_active() {
        switch.set_active(false);
    }

    let active = switch.is_active();
    minutes.set_visible(active);
    period.set_visible(active);

    let sensitive = !locked_usage && (meterability.has_meterable_rules() || preserved_existing);
    switch.set_sensitive(sensitive);

    if let Some(reason) = meterability.unsupported_reason(&caps.os) {
        let (title, icon_name, is_warning) = if !meterability.platform_supported() {
            (
                "Daily usage limit unavailable",
                "dialog-information-symbolic",
                false,
            )
        } else if meterability.has_any_rules() {
            (
                "These rules can't be metered",
                "dialog-warning-symbolic",
                true,
            )
        } else {
            (
                "Add a rule to track daily usage",
                "dialog-information-symbolic",
                false,
            )
        };
        notice.set_title(title);
        notice.set_subtitle(&reason);
        icon.set_icon_name(Some(icon_name));
        if is_warning {
            notice.add_css_class("warning");
        } else {
            notice.remove_css_class("warning");
        }
        notice.set_visible(true);
    } else if let Some(mixed) = meterability.mixed_notice(&caps.os) {
        notice.set_title("Only some rules count toward the daily limit");
        notice.set_subtitle(&mixed);
        icon.set_icon_name(Some("dialog-information-symbolic"));
        notice.remove_css_class("warning");
        notice.set_visible(true);
    } else {
        notice.remove_css_class("warning");
        notice.set_visible(false);
    }
}
