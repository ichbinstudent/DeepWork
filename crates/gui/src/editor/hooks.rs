//! Per-block automation hook editor stored in unprivileged per-user `settings.json`.

use std::rc::Rc;

use crate::prefs;
use crate::widgets::hooks::populate_hook_rows;

use super::{Editor, group};

pub(super) fn build_hooks_group(ed: &Rc<Editor>) -> adw::PreferencesGroup {
    let hooks_group = group(
        "Automation hooks",
        "Your own commands for this block, in addition to the hooks in Settings. They run as you \
         while DeepWork is open or in the background.",
    );

    let initial = ed.hooks.borrow().clone();

    let on_change = {
        let ed = ed.clone();
        Rc::new(move |kind: &str, command: String| {
            ed.hooks.borrow_mut().set_for(kind, command);
        })
    };

    let test_context = {
        let ed = ed.clone();
        Rc::new(move || {
            let block_id = ed.id.clone();
            let name = ed.draft.borrow().config.name.trim().to_string();
            let block_name = (!name.is_empty()).then_some(name);
            let timeout = prefs::load_hooks().effective_timeout_secs();
            (block_id, block_name, timeout)
        })
    };

    populate_hook_rows(&hooks_group, &initial, false, on_change, test_context);
    hooks_group
}
