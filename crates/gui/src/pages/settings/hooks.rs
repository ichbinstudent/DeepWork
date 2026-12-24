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
            .description(
                "Run shell commands under your user account when focus blocks or breaks start and end.",
            )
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

        let help_row = adw::ExpanderRow::builder()
            .title("Environment variables and headless usage")
            .subtitle("Available DEEPWORK_* variables and CLI event streaming")
            .build();
        for (var_name, desc) in [
            (
                "DEEPWORK_EVENT",
                "Event kind (block_started, block_ended, break_started, or break_ended)",
            ),
            (
                "DEEPWORK_EVENT_SEQ",
                "Monotonic daemon event sequence number",
            ),
            ("DEEPWORK_EVENT_TS", "Event timestamp in Unix seconds"),
            ("DEEPWORK_BLOCK_ID", "Focus block identifier"),
            ("DEEPWORK_BLOCK_NAME", "Focus block display name"),
        ] {
            let item = adw::ActionRow::builder()
                .title(var_name)
                .subtitle(desc)
                .activatable(false)
                .selectable(false)
                .build();
            help_row.add_row(&item);
        }
        let headless_row = adw::ActionRow::builder()
            .title("Background and headless setups")
            .subtitle(
                "GUI-managed hooks run while DeepWork is open or in --background tray mode. \
                 For headless automation, run: deepworkctl events --json --follow",
            )
            .activatable(false)
            .selectable(false)
            .build();
        help_row.add_row(&headless_row);
        group.add(&help_row);

        Self { group }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }
}
