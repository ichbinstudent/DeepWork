//! The list of what Focus Coach learned, where the user can overrule it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client};
use deepwork_core::coach::{
    ANY_TAG, CoachResetScope, CoachStatus, CoachTarget, ContextWeight, RulePin,
};
use deepwork_core::now;
use gtk::Align;

use crate::a11y;
use crate::dialogs::{dialog_box, dialog_shell_with_footer};
use crate::util::{
    WrappingActionRow, ask, boxed_list, hbox, icon_button_labeled, present_dialog_with_focus,
    rebuild_listbox, set_control_name, set_row_key, spawn, text_button, wrap_label,
};
use crate::window::Ctx;

const PINS: [(Option<RulePin>, &str); 3] = [
    (None, "Learned"),
    (Some(RulePin::Allow), "Always allow"),
    (Some(RulePin::Deny), "Always check"),
];

fn tag_label(tag: &str) -> String {
    match tag {
        ANY_TAG => "Any tag".into(),
        tag => format!("#{tag}"),
    }
}

fn target(rule: &ContextWeight) -> CoachTarget {
    CoachTarget {
        kind: rule.target_kind,
        key: rule.target_key.clone(),
    }
}

/// Mark what was last used as a distraction in sessions like this one.
pub(super) fn mark_as_distraction(ctx: &Rc<Ctx>, coach: &CoachStatus) {
    let Some(target) = coach.markable_target.clone() else {
        return;
    };
    let tag = coach.workflow_tag.clone().unwrap_or(ANY_TAG.into());
    let pin = |pin| {
        let (tag, target) = (tag.clone(), target.clone());
        ctx.act(move |c| c.coach_pin_rule(&tag, target, pin))
    };
    let marked = pin(Some(RulePin::Deny));
    spawn(with!([ctx, tag, target], async move {
        if marked.await.is_none() {
            return;
        }
        let sessions = match tag.as_str() {
            ANY_TAG => "from now on".into(),
            tag => format!("in #{tag} sessions"),
        };
        let message = format!("{} counts as a distraction {sessions}.", target.key);
        let undo = with!([ctx], move || {
            let (tag, target) = (tag.clone(), target.clone());
            spawn(ctx.act(move |c| c.coach_pin_rule(&tag, target, None)));
        });
        ctx.toast_with_action(&message, "Undo", undo);
    }));
}

/// Shows the rules, once they are loaded.
pub fn open_rules_dialog(ctx: &Rc<Ctx>) {
    spawn(with!([ctx], async move {
        match ctx.store.call(|c| c.coach_rules()).await {
            Ok(rules) => show_rules(&ctx, rules),
            Err(e) => ctx.toast_failure("Couldn't load the learned rules.", &e),
        }
    }));
}

struct RulesDialog {
    ctx: Rc<Ctx>,
    tags: gtk::DropDown,
    list: gtk::ListBox,
    empty: gtk::Label,
    forget_all: gtk::Button,
    close: gtk::Button,
    rules: RefCell<Vec<ContextWeight>>,
    /// The tags in the filter, after "All tags".
    shown_tags: RefCell<Vec<String>>,
    /// While the filter itself is being filled.
    filling: Cell<bool>,
}

fn show_rules(ctx: &Rc<Ctx>, rules: Vec<ContextWeight>) {
    let content = dialog_box(14);
    let about = wrap_label(
        "Your answers to Focus Coach decide how soon it asks about a website or an app again. \
         Older answers count less. You can always overrule them here.",
    )
    .css_classes(["muted-text"])
    .build();
    let tags = gtk::DropDown::from_strings(&["All tags"]);
    tags.set_halign(Align::Start);
    a11y::set_label(&tags, "Show the rules for a workflow tag");
    let list = boxed_list("Learned rules");
    let empty = wrap_label(
        "Nothing learned yet. Rules appear here when you answer a question of Focus Coach, or \
         mark a website or an app as a distraction during a session.",
    )
    .build();
    append!(content; about, tags, list, empty);

    let footer = hbox(8).halign(Align::End).build();
    let forget_all = text_button("Forget all…", &["pill", "destructive-action"]);
    let close = text_button("Close", &["pill", "suggested-action"]);
    append!(footer; forget_all, close);
    let dialog = dialog_shell_with_footer("Learned rules", 560, &content, &widgets![footer]);

    let this = Rc::new(RulesDialog {
        ctx: ctx.clone(),
        tags,
        list,
        empty,
        forget_all,
        close,
        rules: RefCell::default(),
        shown_tags: RefCell::default(),
        filling: Cell::default(),
    });
    this.show(rules);
    this.tags.connect_selected_notify(weak!([this], |_| {
        if !this.filling.get() {
            this.fill_list();
        }
    }));
    this.forget_all
        .connect_clicked(weak!([this], |_| this.ask_to_forget_all()));
    this.close.connect_clicked(with!([dialog], move |_| {
        dialog.close();
    }));
    present_dialog_with_focus(&dialog, &ctx.window, Some(&this.close));
    // `this` stays as long as the dialog does.
    dialog.connect_closed(move |_| this.list.remove_all());
}

impl RulesDialog {
    fn show(self: &Rc<Self>, rules: Vec<ContextWeight>) {
        let mut tags: Vec<_> = rules.iter().map(|rule| rule.workflow_tag.clone()).collect();
        tags.sort();
        tags.dedup();
        self.rules.replace(rules);
        if *self.shown_tags.borrow() != tags {
            let selected = self.selected_tag();
            let position = tags.iter().position(|tag| Some(tag) == selected.as_ref());
            let labels: Vec<_> = tags.iter().map(|tag| tag_label(tag)).collect();
            let labels: Vec<_> = std::iter::once("All tags")
                .chain(labels.iter().map(String::as_str))
                .collect();
            self.filling.set(true);
            self.tags.set_model(Some(&gtk::StringList::new(&labels)));
            self.tags
                .set_selected(position.map_or(0, |position| position as u32 + 1));
            self.filling.set(false);
            self.shown_tags.replace(tags);
        }
        self.fill_list();
    }

    fn selected_tag(&self) -> Option<String> {
        let position = (self.tags.selected() as usize).checked_sub(1)?;
        self.shown_tags.borrow().get(position).cloned()
    }

    fn fill_list(self: &Rc<Self>) {
        let tag = self.selected_tag();
        let rules = self.rules.borrow();
        rebuild_listbox(&self.list, &widgets![self.tags, self.close], |list| {
            let of_tag =
                |rule: &&ContextWeight| tag.as_ref().is_none_or(|t| *t == rule.workflow_tag);
            for rule in rules.iter().filter(of_tag) {
                list.append(&self.row(rule));
            }
        });
        let any = !rules.is_empty();
        self.list.set_visible(any);
        self.tags.set_visible(any);
        self.forget_all.set_visible(any);
        self.empty.set_visible(!any);
    }

    fn row(self: &Rc<Self>, rule: &ContextWeight) -> gtk::ListBoxRow {
        let (key, tag) = (&rule.target_key, tag_label(&rule.workflow_tag));
        let subtitle = format!("{tag} · {}", rule.describe(now()));
        let row = WrappingActionRow::new(key, Some(&subtitle), false);
        let kind = rule.target_kind.as_str();
        set_row_key(&row.row, &format!("{}/{kind}/{key}", rule.workflow_tag));

        let pin = gtk::DropDown::from_strings(&PINS.map(|(_, label)| label));
        let position = PINS.iter().position(|(pin, _)| *pin == rule.pin);
        pin.set_selected(position.unwrap_or(0) as u32);
        pin.set_valign(Align::Center);
        a11y::set_label(&pin, &format!("Rule for {key}, {tag}"));
        set_control_name(&pin, "pin");
        pin.connect_selected_notify(with!(
            [rule],
            weak!([this = self], |pin| {
                if let Some(&(chosen, _)) = PINS.get(pin.selected() as usize) {
                    this.pin(&rule, chosen);
                }
            })
        ));
        row.add_action(&pin);

        let forget = icon_button_labeled(
            "user-trash-symbolic",
            "Forget",
            &format!("Forget the rule for {key}, {tag}"),
        );
        set_control_name(&forget, "remove");
        forget.connect_clicked(with!(
            [rule],
            weak!([this = self], |_| {
                let (tag, target) = (rule.workflow_tag.clone(), target(&rule));
                this.change(move |c| c.coach_forget_rule(&tag, target));
            })
        ));
        row.add_action(&forget);
        row.row
    }

    fn pin(self: &Rc<Self>, rule: &ContextWeight, pin: Option<RulePin>) {
        let (tag, target) = (rule.workflow_tag.clone(), target(rule));
        self.change(move |c| c.coach_pin_rule(&tag, target, pin));
    }

    fn ask_to_forget_all(self: &Rc<Self>) {
        let answer = ask(
            &self.ctx.window,
            "Forget all rules?",
            "Focus Coach starts to learn again from your next answers. Your own rules are deleted, \
             too. Past sessions and the Parking Lot stay.",
            ["Cancel", "Forget all"],
            &widgets![self.close],
        );
        spawn(with!([this = self], async move {
            if answer.await {
                this.change(|c| c.coach_reset_data(CoachResetScope::WeightsOnly));
            }
        }));
    }

    /// Change something, and show what the rules are then, also if it failed.
    fn change(self: &Rc<Self>, op: impl FnOnce(&Client) -> client::Result<bool> + Send + 'static) {
        let changed = self.ctx.act(op);
        spawn(with!([this = self], async move {
            changed.await;
            if let Some(rules) = this.ctx.act(|c| c.coach_rules()).await {
                this.show(rules);
            }
        }));
    }
}

#[cfg(test)]
mod tests;
