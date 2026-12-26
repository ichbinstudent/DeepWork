use deepwork_core::coach::{Feedback, TargetKind};
use deepwork_core::testing::stop_clock;

use super::*;
use crate::util::tests::{
    Find, assert_accessible_label, assert_accessible_value_text, run_on_gtk_thread,
};
use crate::window::tests::test_ctx;

const NOW: f64 = 1_797_422_400.0;

fn rule(tag: &str, key: &str, answer: Option<Feedback>, pin: Option<RulePin>) -> ContextWeight {
    let mut rule = ContextWeight::new(tag, TargetKind::Domain, key);
    if let Some(answer) = answer {
        rule.record(answer, NOW);
    }
    ContextWeight { pin, ..rule }
}

fn rules() -> Vec<ContextWeight> {
    let parked = Some(Feedback::Parked);
    vec![
        rule("writing", "reddit.com", parked, None),
        rule("coding", "reddit.com", None, Some(RulePin::Allow)),
        rule(ANY_TAG, "cooking.example", None, Some(RulePin::Deny)),
    ]
}

#[test]
fn rules_are_listed_with_their_reason_and_filtered_by_tag() {
    run_on_gtk_thread(|| {
        stop_clock(NOW);
        let ctx = test_ctx([]);
        show_rules(&ctx, rules());
        let dialog = ctx.dialog();
        let all = [
            "writing/domain/reddit.com",
            "coding/domain/reddit.com",
            "*/domain/cooking.example",
        ];
        assert_eq!(dialog.keys(), all);
        let row = |key: &str| dialog.row(key);
        let pin = |key: &str| row(key).control::<gtk::DropDown>("pin");
        assert!(row(all[0]).says("#writing · Asks sooner (1× parked)"));
        assert!(row(all[1]).says("#coding · Always allowed"));
        assert!(row(all[2]).says("Any tag · Always checked"));
        assert_eq!(all.map(|key| pin(key).selected()), [0, 1, 2]);
        assert_accessible_label(&pin(all[0]), "Rule for reddit.com, #writing");
        assert_accessible_value_text(&pin(all[1]), "Always allow");

        // "All tags", then "*", "coding", and "writing".
        let tags: gtk::DropDown = dialog.get(|d: &gtk::DropDown| d.widget_name() == "GtkDropDown");
        tags.set_selected(3);
        assert_accessible_value_text(&tags, "#writing");
        assert_eq!(dialog.keys(), all[..1]);
        tags.set_selected(0);
        assert_eq!(dialog.keys(), all);
    });
}

#[test]
fn without_rules_the_dialog_says_where_they_come_from() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        show_rules(&ctx, vec![]);
        let dialog = ctx.dialog();
        assert!(dialog.has(|l: &gtk::Label| {
            l.label().starts_with("Nothing learned yet.") && l.get_visible()
        }));
        assert!(!dialog.button("Forget all…").get_visible());
        assert!(!dialog.only::<gtk::DropDown>().get_visible());
    });
}

#[cfg(unix)]
mod with_service {
    use super::*;
    use crate::util::has_focus_within;
    use crate::util::tests::wait_for;
    use crate::window::tests::{TestCtx, block, with_service};
    use deepwork_core::protocol::{Request, Response};
    use deepwork_core::testing::MockDaemon;
    use std::sync::{Arc, Mutex};

    type Rules = Arc<Mutex<Vec<ContextWeight>>>;

    /// A service that keeps [`rules`].
    fn service() -> (MockDaemon, TestCtx, Rules) {
        let kept = Rules::new(Mutex::new(rules()));
        let rules = kept.clone();
        let (daemon, ctx) = with_service(&block("work", "Work"), move |_, request| {
            let mut rules = rules.lock().unwrap();
            match request {
                Request::CoachRules => Response::ok(&*rules),
                Request::CoachPinRule {
                    workflow_tag,
                    target,
                    pin,
                } => {
                    let found = rules.iter_mut().find(|rule| {
                        rule.workflow_tag == workflow_tag && rule.target_key == target.key
                    });
                    match found {
                        Some(rule) => rule.pin = pin,
                        None => rules.push(rule(&workflow_tag, &target.key, None, pin)),
                    }
                    Response::ok(true)
                }
                Request::CoachForgetRule {
                    workflow_tag,
                    target,
                } => {
                    rules.retain(|rule| {
                        rule.workflow_tag != workflow_tag || rule.target_key != target.key
                    });
                    Response::ok(true)
                }
                Request::CoachResetData {
                    scope: CoachResetScope::WeightsOnly,
                } => {
                    rules.clear();
                    Response::ok(true)
                }
                _ => Response::ok(()),
            }
        });
        (daemon, ctx, kept)
    }

    #[test]
    fn rules_can_be_changed_and_forgotten() {
        run_on_gtk_thread(|| {
            let (_daemon, ctx, kept) = service();
            open_rules_dialog(&ctx);
            wait_for(|| ctx.window.visible_dialog().is_some());
            let dialog = ctx.dialog();
            let pin = |key: &str| dialog.row(key).control::<gtk::DropDown>("pin");

            let reddit = "writing/domain/reddit.com";
            wait_for(|| pin(reddit).is_mapped());
            assert!(pin(reddit).grab_focus());
            pin(reddit).set_selected(2);
            wait_for(|| {
                dialog
                    .row(reddit)
                    .says("#writing · Always checked (1× parked)")
            });
            assert!(has_focus_within(&pin(reddit)));
            assert_eq!(kept.lock().unwrap()[0].pin, Some(RulePin::Deny));

            dialog.remove_row(reddit);
            wait_for(|| dialog.keys().len() == 2);
            assert_eq!(kept.lock().unwrap().len(), 2);

            dialog.press("Forget all…");
            ctx.alert("Forget all rules?").press("Forget all");
            wait_for(|| kept.lock().unwrap().is_empty() && dialog.keys().is_empty());
        });
    }

    #[test]
    fn marking_a_distraction_can_be_undone() {
        run_on_gtk_thread(|| {
            let (_daemon, ctx, kept) = service();
            let coach = CoachStatus {
                workflow_tag: Some("writing".into()),
                markable_target: Some(CoachTarget {
                    kind: TargetKind::Domain,
                    key: "blog.example".into(),
                }),
                ..CoachStatus::default()
            };
            mark_as_distraction(&ctx, &coach);
            let message = "blog.example counts as a distraction in #writing sessions.";
            wait_for(|| ctx.toasts.says(message));
            let marked = |pin| {
                let rules = kept.lock().unwrap();
                let rule = rules.iter().find(|rule| rule.target_key == "blog.example");
                rule.is_some_and(|rule| rule.workflow_tag == "writing" && rule.pin == pin)
            };
            assert!(marked(Some(RulePin::Deny)));
            let undo = |b: &gtk::Button| b.is_mapped() && b.says("Undo");
            wait_for(|| ctx.toasts.has(undo));
            ctx.toasts.get(undo).emit_clicked();
            wait_for(|| marked(None));
        });
    }
}
