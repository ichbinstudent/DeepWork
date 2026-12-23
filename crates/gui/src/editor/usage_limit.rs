//! Daily usage limit controls and live rule-aware meterability feedback.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{BlockConfig, classify_usage_limit_meterability};
use deepwork_core::protocol::Capabilities;

use super::{Editor, group};
use crate::util::decorative_icon;

pub(super) struct UsageLimitControls {
    group: adw::PreferencesGroup,
    usage_switch: adw::SwitchRow,
    usage_minutes: adw::SpinRow,
    usage_notice: adw::ActionRow,
    notice_icon: gtk::Image,
}

impl UsageLimitControls {
    pub(super) fn new(cfg: &BlockConfig, caps: &Capabilities) -> Self {
        let can_apps = caps.apps && caps.usage_limit_apps;
        let can_websites = caps.https_filter && caps.usage_limit_websites;
        let usage_active = cfg.usage_limit_enabled && cfg.usage_limit_minutes > 0;
        let usage_subtitle = if can_apps && can_websites {
            "Automatically block this list after this many minutes of daily app or website use"
                .to_string()
        } else if can_apps {
            format!(
                "Automatically block this list after this many minutes of daily app use on {}",
                caps.os
            )
        } else if can_websites {
            format!(
                "Automatically block this list after this many minutes of daily website use on {}",
                caps.os
            )
        } else {
            format!(
                "Automatic daily usage limits aren't available on {} yet",
                caps.os
            )
        };

        let usage_switch = adw::SwitchRow::builder()
            .title("Daily usage limit")
            .subtitle(&usage_subtitle)
            .use_markup(false)
            .active(usage_active)
            .sensitive(can_apps || can_websites || usage_active)
            .build();

        let usage_minutes = adw::SpinRow::with_range(1.0, 24.0 * 60.0, 5.0);
        usage_minutes.set_title("Daily limit (minutes)");
        usage_minutes.set_subtitle("Blocks until midnight once active usage reaches this limit");
        usage_minutes.set_value(if cfg.usage_limit_minutes > 0 {
            cfg.usage_limit_minutes
        } else {
            30
        } as f64);
        usage_minutes.set_visible(usage_active);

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

        Self {
            group: grp,
            usage_switch,
            usage_minutes,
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

    let sync_usage = {
        let (ed, usage_switch, usage_minutes) =
            (ed.clone(), usage_switch.clone(), usage_minutes.clone());
        move || {
            let active = usage_switch.is_active();
            usage_minutes.set_visible(active);
            let mut draft = ed.draft.borrow_mut();
            let c = &mut draft.config;
            if active {
                c.usage_limit_enabled = true;
                c.usage_limit_minutes = (usage_minutes.value() as u32).max(1);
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
    usage_minutes.connect_value_notify(move |_| sync_usage());

    if locked && original.usage_limit_enabled && original.usage_limit_minutes > 0 {
        usage_switch.set_sensitive(false);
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
    let notice = &controls.usage_notice;
    let icon = &controls.notice_icon;

    if !meterability.has_meterable_rules() && !preserved_existing && switch.is_active() {
        switch.set_active(false);
    }

    let active = switch.is_active();
    minutes.set_visible(active);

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
