//! "Automation hooks" global preference section stored in per-user `settings.json`.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::prefs::{self, MAX_HOOK_TIMEOUT_SECS, MIN_HOOK_TIMEOUT_SECS};
use crate::widgets::hooks::populate_hook_rows;
use crate::window::Ctx;

pub(super) struct HooksSection {
    group: adw::PreferencesGroup,
}

impl HooksSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let initial = prefs::load_hooks();
        let group = adw::PreferencesGroup::builder()
            .title("Automation hooks")
            .description("Run commands on your computer when focus blocks or breaks start and end.")
            .build();

        let timeout_row = adw::SpinRow::with_range(
            MIN_HOOK_TIMEOUT_SECS as f64,
            MAX_HOOK_TIMEOUT_SECS as f64,
            5.0,
        );
        timeout_row.set_title("Hook timeout (seconds)");
        timeout_row.set_subtitle(
            "Maximum time a hook command may run before being terminated (default 30s)",
        );
        timeout_row.set_value(initial.effective_timeout_secs() as f64);
        group.add(&timeout_row);

        let state = Rc::new(RefCell::new(initial));

        {
            let state = state.clone();
            timeout_row.connect_value_notify(move |r| {
                let mut guard = state.borrow_mut();
                guard.timeout_secs = prefs::clamp_hook_timeout(r.value() as u32);
                prefs::save_global_hooks(guard.global.clone(), guard.timeout_secs);
            });
        }

        let on_change = {
            let state = state.clone();
            let ctx = ctx.clone();
            Rc::new(move |kind: &str, command: String| {
                let mut guard = state.borrow_mut();
                guard.global.set_for(kind, command);
                prefs::save_global_hooks(guard.global.clone(), guard.timeout_secs);
                ctx.toast("Saved hook");
            })
        };

        let test_context = {
            let state = state.clone();
            Rc::new(move || {
                let timeout = state.borrow().effective_timeout_secs();
                (None, None, timeout)
            })
        };

        let initial_global = state.borrow().global.clone();
        populate_hook_rows(&group, &initial_global, true, on_change, test_context);
        group.add(&build_developer_reference_row());

        Self { group }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }
}

fn build_developer_reference_row() -> adw::ExpanderRow {
    let expander = adw::ExpanderRow::builder()
        .title("Developer reference")
        .subtitle("Environment variables, background mode, and CLI event stream")
        .expanded(false)
        .build();

    let env_row = adw::ActionRow::builder()
        .title("Environment variables")
        .subtitle(
            "DEEPWORK_EVENT, DEEPWORK_EVENT_SEQ, DEEPWORK_EVENT_TS, DEEPWORK_BLOCK_ID, \
             and DEEPWORK_BLOCK_NAME",
        )
        .build();
    env_row.add_css_class("property");

    let background_row = adw::ActionRow::builder()
        .title("Background mode")
        .subtitle(
            "GUI-managed hooks only run while DeepWork is open or running in --background \
             tray mode.",
        )
        .build();
    background_row.add_css_class("property");

    let cli_row = adw::ActionRow::builder()
        .title("Headless event stream")
        .subtitle("For headless setups, subscribe to “deepworkctl events --json --follow”.")
        .build();
    cli_row.add_css_class("property");

    expander.add_row(&env_row);
    expander.add_row(&background_row);
    expander.add_row(&cli_row);
    expander
}
