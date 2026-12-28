//! Choosing the apps of a block.

use std::rc::Rc;

use adw::prelude::*;

use super::{rule_row, texts};
use crate::apps;
use crate::dialogs;
use crate::editor::Editor;
use crate::editor::draft::{BlockDraft, Rules};
use crate::util::{list_rows, row_key};

/// The typed `text` as a rule. Linux lets only programs run that are certain to
/// be part of the system, so this finds out what is meant.
#[cfg(target_os = "linux")]
pub(super) fn resolve(kind: Rules, draft: &BlockDraft, text: String) -> Result<String, String> {
    if kind == Rules::Apps && draft.is_allow_only(kind) {
        deepwork_core::model::resolve_linux_allow_rule(&text).map_err(|e| e.0)
    } else {
        Ok(text)
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn resolve(_: Rules, _: &BlockDraft, text: String) -> Result<String, String> {
    Ok(text)
}

/// Changes only the rows of `rules`, because there can be many others.
fn toggle(ed: &Rc<Editor>, rules: &[String], add: bool) -> Result<Vec<String>, String> {
    let before = ed.draft.borrow().config.apps.len();
    let removed = if add {
        let rules = rules.iter().map(String::as_str);
        ed.draft.borrow_mut().add_all(Rules::Apps, rules)?;
        vec![]
    } else {
        ed.draft.borrow_mut().remove(Rules::Apps, rules)
    };
    let this = ed.rules(Rules::Apps);
    this.error.clear();
    let (allow_only, apps) = {
        let draft = ed.draft.borrow();
        (draft.is_allow_only(Rules::Apps), draft.config.apps.clone())
    };
    for rule in apps.iter().skip(before) {
        this.list.prepend(&rule_row(ed, Rules::Apps, rule, None).0);
    }
    let is_removed = |row: &gtk::ListBoxRow| row_key(row).is_some_and(|k| removed.contains(&k));
    let rows: Vec<_> = list_rows(&this.list).filter(is_removed).collect();
    rows.iter().for_each(|row| this.list.remove(row));
    this.list.set_visible(!apps.is_empty());
    this.group
        .set_title(&texts::group_title(Rules::Apps, allow_only, apps.len()));
    ed.refresh_usage_limit();
    Ok(apps)
}

pub(super) fn choose(ed: &Rc<Editor>) {
    if ed.installed.borrow().is_empty()
        && let Some(cached) = apps::cached_installed()
    {
        ed.installed.replace(apps::resolve_installed(cached));
    }
    // The dialog takes the focus from a number that is still being typed, which changes the draft.
    let (mode, chosen, fixed) = {
        let draft = ed.draft.borrow();
        let fixed = draft.fixed(Rules::Apps).to_vec();
        (draft.config.app_mode, draft.config.apps.clone(), fixed)
    };
    dialogs::choose_app(
        &ed.ctx,
        &ed.installed.borrow(),
        None,
        mode,
        [&chosen, &fixed],
        with!([ed], move |rules, add| toggle(&ed, rules, add)),
    );
}
