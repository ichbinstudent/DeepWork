//! Break allowance and Pomodoro controls for the block editor.

use std::rc::Rc;

use adw::prelude::*;

use super::{Editor, group};

pub(super) fn build_breaks_group(ed: &Rc<Editor>) -> adw::PreferencesGroup {
    let (cfg, original, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.clone(), draft.original.clone(), draft.locked)
    };
    let caps = ed.ctx.store.capabilities();
    let breaks = group("Breaks &amp; daily limit", "");

    let usage_active = cfg.usage_limit_enabled && cfg.usage_limit_minutes > 0;
    let usage_supported = caps.usage_limit_apps || caps.usage_limit_websites;
    let usage_subtitle = if caps.usage_limit_apps && caps.usage_limit_websites {
        "Automatically block this list after this many minutes of daily app or website use"
            .to_string()
    } else if caps.usage_limit_apps {
        format!(
            "Tracks applications only on {}; automatic website usage metering requires the Linux HTTPS filter",
            caps.os
        )
    } else if caps.usage_limit_websites {
        format!(
            "Tracks websites only on {}; automatic application usage metering isn't available yet",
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
        .active(usage_active)
        .sensitive(usage_supported || usage_active)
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
    breaks.add(&usage_switch);
    breaks.add(&usage_minutes);

    let allowance = adw::SpinRow::with_range(0.0, 240.0, 5.0);
    allowance.set_title("Daily break allowance");
    allowance.set_subtitle("Minutes per day you may pause this block, even when it's locked");
    allowance.set_value(cfg.allowance_minutes as f64);
    {
        let ed = ed.clone();
        allowance.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.allowance_minutes = r.value() as u32
        });
    }
    breaks.add(&allowance);
    let pomo_enabled = cfg.break_every > 0 && cfg.break_length > 0;
    let pomo = adw::ExpanderRow::builder()
        .title("Pomodoro breaks")
        .subtitle("Unblock everything for regular short and optional long breaks")
        .show_enable_switch(true)
        .enable_expansion(pomo_enabled)
        .expanded(pomo_enabled)
        .build();
    let every = adw::SpinRow::with_range(5.0, 240.0, 5.0);
    every.set_title("Focus for (minutes)");
    every.set_value(if cfg.break_every > 0 {
        cfg.break_every
    } else {
        25
    } as f64);
    let length = adw::SpinRow::with_range(1.0, 60.0, 1.0);
    length.set_title("Then take a break of (minutes)");
    length.set_value(if cfg.break_length > 0 {
        cfg.break_length
    } else {
        5
    } as f64);
    let long_length = adw::SpinRow::with_range(0.0, 240.0, 5.0);
    long_length.set_title("Long break (minutes)");
    long_length.set_subtitle("Set to 0 to disable long breaks");
    long_length.set_value(cfg.long_break_length as f64);
    let long_every =
        adw::SpinRow::with_range(0.0, deepwork_core::model::MAX_LONG_BREAK_EVERY as f64, 1.0);
    long_every.set_title("Cycles before long break");
    long_every.set_subtitle("Focus intervals before a long break (0 = off)");
    long_every.set_value(cfg.long_break_every as f64);
    pomo.add_row(&every);
    pomo.add_row(&length);
    pomo.add_row(&long_length);
    pomo.add_row(&long_every);
    let sync_pomo = {
        let (ed, pomo, every, length, long_length, long_every) = (
            ed.clone(),
            pomo.clone(),
            every.clone(),
            length.clone(),
            long_length.clone(),
            long_every.clone(),
        );
        move || {
            let mut draft = ed.draft.borrow_mut();
            let c = &mut draft.config;
            if pomo.enables_expansion() {
                c.break_every = every.value() as u32;
                c.break_length = length.value() as u32;
                c.long_break_length = long_length.value() as u32;
                c.long_break_every = long_every.value() as u32;
            } else {
                c.break_every = 0;
                c.break_length = 0;
                c.long_break_length = 0;
                c.long_break_every = 0;
            }
        }
    };
    {
        let f = sync_pomo.clone();
        pomo.connect_enable_expansion_notify(move |_| f());
    }
    {
        let f = sync_pomo.clone();
        every.connect_value_notify(move |_| f());
    }
    {
        let f = sync_pomo.clone();
        length.connect_value_notify(move |_| f());
    }
    {
        let f = sync_pomo.clone();
        long_length.connect_value_notify(move |_| f());
    }
    long_every.connect_value_notify(move |_| sync_pomo());
    if locked {
        allowance
            .adjustment()
            .set_upper(original.allowance_minutes as f64);
        pomo.set_sensitive(false);
    }
    breaks.add(&pomo);
    breaks
}
