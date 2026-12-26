use super::*;
use crate::announce::capture_announcements;
use crate::util::tests::{Find, assert_accessible_label, pump_events, run_on_gtk_thread};
use crate::window::tests::{block, running, test_app};
use deepwork_core::coach::{
    CoachMood, CoachStatus, CoachVisualState, CoachWords, ContextClassification,
};
use deepwork_core::model::{LockKind, PomodoroDetail, PomodoroPhase};
use deepwork_core::protocol::{BlockStatus, Status};
use deepwork_core::testing::{rows, stop_clock};
use gtk::AccessibleRole;

const T: f64 = 1_800_000_000.0;

/// An active block that is described as "Name 25m locked paused", for example.
fn described(text: &str) -> BlockStatus {
    let mut words = text.split(' ');
    let name = words.next().unwrap();
    let mut b = running(name, name);
    b.config_mut().color = "blue".into();
    let minutes = |word: &str| {
        60.0 * word
            .trim_matches(char::is_alphabetic)
            .parse::<f64>()
            .unwrap()
    };
    b.window_end = Some(T + minutes(words.next().unwrap()));
    for word in words {
        let detail = |phase, left| {
            let (cycle, cycles_per_long_break, break_total_seconds) = (2, 4, 300.0);
            PomodoroDetail {
                phase,
                seconds_until_switch: left,
                cycle,
                cycles_per_long_break,
                break_total_seconds,
            }
        };
        let mut pomodoro = |phase, left: f64| {
            b.enforcing = phase == PomodoroPhase::Focus;
            b.on_break = !b.enforcing;
            b.pomodoro = Some((b.on_break, left));
            b.pomodoro_detail = Some(detail(phase, left));
        };
        match word {
            "inactive" => b = block(name, name),
            "locked" | "strict" => {
                let is_strict = word == "strict";
                b.config_mut().lock = if is_strict {
                    LockKind::Strict
                } else {
                    LockKind::Random
                };
                (b.locked, b.session_locked) = (true, true);
            }
            "pending" => b.cooldown_unlock_at = T + 60.0,
            "claim" => b.cooldown_claim_until = T + 60.0,
            "undo" => b.undo_grace_until = T + 60.0,
            "paused" => {
                (b.enforcing, b.on_break, b.paused) = (false, true, true);
                b.pause_until = T + 300.0;
            }
            "break" => (b.enforcing, b.on_break) = (false, true),
            "allowance" => {
                b.config_mut().allowance_minutes = 15;
                b.allowance_left = 600.0;
            }
            "waiting" => b.break_cooldown_until = T + 180.0,
            "pomodoro" => pomodoro(PomodoroPhase::Focus, 900.0),
            "old-pomodoro" => b.pomodoro = Some((false, 900.0)),
            "short" => pomodoro(PomodoroPhase::ShortBreak, 240.0),
            "long" => pomodoro(PomodoroPhase::LongBreak, 900.0),
            word => panic!("{word}"),
        }
        if ["pending", "claim"].contains(&word) {
            b.config_mut().lock = LockKind::Cooldown;
        }
    }
    b
}

/// A Focus Coach session, described as "coach-drift", for example.
fn coach(text: &str) -> CoachStatus {
    let visual_state = match text {
        "coach-focused" | "coach-away" => CoachVisualState::Focused,
        "coach-detour" => CoachVisualState::Grace,
        "coach-drift" => CoachVisualState::AmbientDrift,
        text => panic!("{text}"),
    };
    CoachStatus {
        intent: "Thesis".into(),
        planned_end_at: T + 2400.0,
        visual_state,
        active_classification: match text {
            "coach-focused" => ContextClassification::OnTask,
            "coach-away" => ContextClassification::Idle,
            _ => ContextClassification::Drift,
        },
        ..CoachStatus::default()
    }
}

fn status(blocks: &str) -> Status {
    let mut status = crate::window::tests::status(1, []);
    if blocks == "frozen" {
        status.frozen_until = T + 1800.0;
        return status;
    }
    let parts = blocks.split(", ").filter(|b| !b.is_empty());
    let (sessions, blocks): (Vec<_>, Vec<_>) = parts.partition(|p| p.starts_with("coach-"));
    status.blocks = blocks.into_iter().map(described).collect();
    status.coach = sessions.first().map(|text| coach(text));
    status
}

/// The buttons are "Break; Add; Stop", as their tooltips say.
#[test]
fn shows_the_block_that_ends_last() {
    for [blocks, title, phase, countdown, others, buttons] in rows(
        "offline                 | DeepWork      | Offline        | --:--   | | -; -; -
         Work 25m inactive       | DeepWork      | Idle           | Ready   | | -; -; -
         frozen                  | Screen Frozen | Frozen locked  | 30:00   | | -; -; -
         coach-focused           | Thesis | Focused active        | 40:00   | | -; -; End and review
         coach-drift             | Thesis | Drift detected locked | 40:00   | | -; -; End and review
         coach-away              | Thesis | Away break            | 40:00   | | -; -; End and review
         Work 25m, coach-drift   | Work   | Focus active          | 25:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m                | Work   | Focus active          | 25:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m allowance      | Work   | Focus active          | 25:00   | | Take a break (10 min left today); Add 15 minutes to Work; Stop block
         Work 25m allowance waiting | Work | Focus active         | 25:00   | | Break cooldown (3 min left); Add 15 minutes to Work; Stop block
         Work 25m paused         | Work   | Break break           | 05:00   | | End break; Add 15 minutes to Work; Stop block
         Work 25m break          | Work   | Break break           | 00:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m undo           | Work   | Focus active          | 25:00   | | -; Add 15 minutes to Work; Undo start
         Work 25m locked         | Work   | Focus locked          | 25:00   | | -; Add 15 minutes to Work…; Unlock block
         Work 25m strict         | Work   | Focus locked          | 25:00   | | -; Add 15 minutes to Work…; Locked
         Work 25m locked pending | Work   | Focus locked          | 25:00   | | -; Add 15 minutes to Work…; Cooldown pending
         Work 25m locked claim   | Work   | Focus locked          | 25:00   | | -; Add 15 minutes to Work…; Confirm unlock
         Work 25m pomodoro       | Work   | Pomodoro 2/4 active   | 15:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m old-pomodoro   | Work   | Pomodoro active       | 15:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m short          | Work   | Pomodoro Break break  | 04:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m long           | Work   | Long Break break      | 15:00   | | -; Add 15 minutes to Work; Stop block
         Work 25m allowance, Social 60m locked | Social | Focus locked | 1:00:00 | Work — Focus | -; Add 15 minutes to Social…; Unlock Social
         Work 25m locked, Social 60m paused    | Social | Break break  | 05:00   | Work — Focus | End break for Social; Add 15 minutes to Social; Stop Social
         Work 25m locked, Social 60m short     | Social | Pomodoro Break break | 04:00 | Work — Focus | -; Add 15 minutes to Social; Stop Social
         Work 25m locked, Social 60m allowance | Social | Focus active | 1:00:00 | Work — Focus | Take a break from Social (10 min left today); Add 15 minutes to Social; Stop Social
         Work 25m long, Social 60m allowance waiting undo | Social | Focus active | 1:00:00 | Work — Long Break | Break cooldown for Social (3 min left); Add 15 minutes to Social; Undo start Social
         A 1m, B 2m, C 3m strict               | C | Focus locked | 03:00 | A — Focus, B — Focus | -; Add 15 minutes to C…; C is locked
         A 1m, B 2m locked pending | B | Focus locked | 02:00 | A — Focus | -; Add 15 minutes to B…; Cooldown pending for B
         A 1m, B 2m locked claim   | B | Focus locked | 02:00 | A — Focus | -; Add 15 minutes to B…; Confirm unlock for B",
    ) {
        let status = Some(status(if blocks == "offline" { "" } else { blocks }));
        let view = View::new(status.as_ref().filter(|_| blocks != "offline"), T);
        let shown = format!("{} {}", view.phase, view.class);
        assert_eq!([&view.title, shown.trim(), &view.countdown], [title, phase, countdown], "{blocks}");
        assert_eq!(view.others.join(", "), others, "{blocks}");
        let tooltip = |b: &Option<Button>| b.as_ref().map_or("-".into(), |b| b.tooltip.clone());
        let shown = [&view.break_button, &view.add_button, &view.stop_button].map(tooltip);
        assert_eq!(shown.join("; "), buttons, "{blocks}");
        assert_eq!(view.is_active(), !["offline", "Work 25m inactive"].contains(&blocks));
        assert_eq!(view.color.is_some(), view.is_active());
    }
}

#[test]
fn shows_the_coach_with_and_without_a_block() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        let store = Store::offline();
        let (mini, log) = mini_timer(&store);
        mini.show(false);
        assert!(!mini.coach.get_visible());

        store.set_status(Ok(status("coach-focused")), true);
        assert_eq!(mini.title.label(), "Thesis");
        assert!(!mini.coach.get_visible() && !mini.add_button.get_visible());
        assert_accessible_label(&mini.stop_button, "End Focus Coach session Thesis");
        assert!(mini.stop_button.has_css_class("error"));
        mini.stop_button.emit_clicked();
        assert_eq!(log.take(), ["StopCoach"]);

        store.set_status(Ok(status("Work 25m, coach-drift")), true);
        assert_eq!(mini.title.label(), "Work");
        assert!(mini.coach.get_visible() && mini.add_button.get_visible());
        assert_eq!(mini.coach_phase.label(), "Drift detected");
        assert!(mini.coach_phase.has_css_class("locked"));
        assert_eq!(mini.coach_goal.label(), "Thesis");
        assert!(mini.talk.get_visible() && !mini.tip.get_visible());
        assert_eq!(mini.owl.mood(), CoachMood::Concerned);

        store.set_status(Ok(status("Work 25m")), true);
        assert!(!mini.coach.get_visible());
        mini.hide(false);
    });
}

#[test]
fn comes_up_with_what_the_coach_says() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        prefs::save_mini_timer_auto_show(false);
        let store = Store::offline();
        store.set_status(Ok(status("coach-focused")), true);
        let (mini, log) = mini_timer(&store);
        let news = |line: &str, has_review| News {
            words: CoachWords {
                mood: CoachMood::Concerned,
                line: line.into(),
                tip: Some("Take a break.".into()),
            },
            has_review,
        };
        let heard = capture_announcements(|| {
            mini.say(news("One hour!", false));
            pump_events();
        });
        assert!(heard.iter().any(|a| a.message == "One hour! Take a break."));
        assert!(mini.is_visible() && store.mini_timer_visible());
        assert_eq!(
            (mini.line.label(), mini.tip.label()),
            ("One hour!".into(), "Take a break.".into())
        );
        assert!(!mini.review.get_visible());
        assert_eq!(mini.owl.mood(), CoachMood::Concerned);
        assert!(gtk::prelude::GtkWindowExt::focus(&mini.window).is_none());

        // It stays while the time goes on, and goes by itself then.
        store.set_status(Ok(status("coach-focused")), true);
        assert_eq!(mini.line.label(), "One hour!");
        mini.end_news();
        assert!(!mini.is_visible());
        assert_eq!(log.take(), ["closed"]);

        // A window that is there anyway stays.
        mini.show(false);
        mini.say(news("One hour!", false));
        mini.end_news();
        assert!(mini.is_visible() && log.take().is_empty());
        assert!(mini.line.label() != "One hour!" && !mini.tip.get_visible());
        mini.hide(false);

        // Someone has to see that a session is over, until the next one starts.
        store.set_status(Ok(status("")), true);
        mini.say(news("That's it.", true));
        mini.end_news();
        assert!(mini.is_visible() && mini.review.get_visible());
        mini.review.emit_clicked();
        assert_eq!(log.take(), ["ReviewCoach"]);
        store.set_status(Ok(status("coach-focused")), true);
        assert!(!mini.is_visible());
        assert_eq!(log.take(), ["closed"]);

        // The window stays if it's wanted for the whole session.
        store.set_status(Ok(status("")), true);
        mini.say(news("That's it.", true));
        prefs::save_mini_timer_auto_show(true);
        store.set_status(Ok(status("coach-focused")), true);
        prefs::save_mini_timer_auto_show(false);
        assert!(mini.is_visible() && !mini.review.get_visible());
        mini.say(news("One hour!", false));
        mini.end_news();
        assert!(mini.is_visible());
        mini.hide(false);
    });
}

#[test]
fn stays_on_the_screen() {
    let screen = [0, 0, 1000, 700];
    for (window, margin, place_at) in [
        ([100, 100, 360, 200], None, (100, 100)),
        ([900, 650, 1160, 750], None, (740, 600)),
        ([-50, -20, 210, 80], None, (0, 0)),
        ([100, 100, 360, 200], Some(16), (724, 584)),
    ] {
        assert_eq!(place(window, screen, margin), place_at);
    }
}

/// A mini timer that writes down what it asks the app for.
fn mini_timer(store: &Rc<Store>) -> (Rc<MiniTimer>, Rc<RefCell<Vec<String>>>) {
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let add = with!([log], move |text| log.borrow_mut().push(text));
    let callbacks = MiniTimerCallbacks {
        on_action: Rc::new(with!([add], move |action| add(format!("{action:?}")))),
        on_error: Rc::new(with!([add], move |e: &ClientError| add(e.to_string()))),
        on_closed: Rc::new(move || add("closed".into())),
    };
    (MiniTimer::new(&test_app(), store.clone(), callbacks), log)
}

#[test]
fn follows_the_status_while_the_main_window_is_hidden() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        let store = Store::offline();
        let (mini, log) = mini_timer(&store);
        assert!(!store.mini_timer_visible());
        mini.show(false);
        assert!(mini.is_visible() && store.mini_timer_visible());
        for (blocks, title, phase, others) in [
            ("Work 25m allowance", "Work", "Focus", None),
            (
                "Work 25m, Social 60m locked allowance",
                "Social",
                "Focus",
                Some("1 other active block:\nWork — Focus"),
            ),
            (
                "Work 25m paused, Social 60m paused",
                "Social",
                "Break",
                Some("1 other active block:\nWork — Break"),
            ),
            (
                "A 1m, B 2m, Quarterly-Architecture-Review 60m",
                "Quarterly-Architecture-Review",
                "Focus",
                Some("2 other active blocks:\nA — Focus\nB — Focus"),
            ),
        ] {
            store.set_status(Ok(status(blocks)), true);
            assert_eq!(
                (mini.title.label().as_str(), mini.phase.label().as_str()),
                (title, phase)
            );
            assert_eq!(mini.title.tooltip_text().as_deref(), Some(title));
            assert_accessible_label(&mini.title, title);
            assert_eq!(mini.others.get_visible(), others.is_some());
            if let Some(others) = others {
                let count = others.lines().count() - 1;
                assert_eq!(mini.others.label(), format!("+{count}"));
                assert_eq!(mini.others.tooltip_text().as_deref(), Some(others));
                assert_accessible_label(&mini.others, &others.replace('\n', "; "));
            }
            assert_accessible_label(&mini.add_button, &format!("Add 15 minutes to {title}"));
            assert!(mini.add_button.get_visible() && mini.dot.has_css_class("blue"));
        }

        // The buttons, one after the other.
        store.set_status(Ok(status("Work 25m allowance locked")), true);
        assert!(!mini.stop_button.has_css_class("error"));
        for button in [&mini.break_button, &mini.add_button, &mini.stop_button] {
            button.emit_clicked();
        }
        store.set_status(Ok(status("Work 25m paused")), true);
        assert!(mini.stop_button.has_css_class("error"));
        assert_eq!(mini.break_button.label().as_deref(), Some("End"));
        mini.stop_button.emit_clicked();
        let open = mini.window.control::<gtk::Button>("mini-timer-restore");
        open.emit_clicked();
        let actions = [
            r#"Break("Work")"#,
            r#"AddTime("Work", 15)"#,
            r#"Unlock("Work")"#,
            r#"Stop("Work")"#,
            r#"Open(Some("focus"))"#,
        ];
        assert_eq!(log.take(), actions);
        // There is no service that could answer this one.
        mini.break_button.emit_clicked();
        assert!(!mini.break_button.is_sensitive());
        crate::util::tests::wait_for(|| mini.break_button.is_sensitive());
        assert_eq!(log.take().len(), 1);

        mini.hide(false);
        assert!(!mini.is_visible() && !store.mini_timer_visible());
        assert_eq!(mini.view.borrow().state, State::Offline);
    });
}

#[test]
fn can_be_resized_for_large_text() {
    run_on_gtk_thread(|| {
        let (mini, _) = mini_timer(&Store::offline());
        assert!(mini.window.is_resizable());
        for widget in [
            mini.phase.upcast_ref::<gtk::Widget>(),
            mini.break_button.upcast_ref(),
        ] {
            assert!(widget.parent().unwrap().is::<adw::WrapBox>());
        }
        let status = mini.countdown.parent().unwrap();
        assert_eq!(status.accessible_role(), AccessibleRole::Status);
        assert!(status.parent().unwrap().is::<adw::WrapBox>());
        assert!(mini.countdown.relates(gtk::AccessibleRelation::LabelledBy));
        assert_eq!(mini.dot.accessible_role(), AccessibleRole::Presentation);
        assert!(gtk::test_accessible_has_state(
            &mini.dot,
            gtk::AccessibleState::Hidden
        ));
    });
}

#[test]
fn announces_new_phases_while_the_main_window_is_hidden() {
    run_on_gtk_thread(|| {
        let store = Store::offline();
        let said = |act: &dyn Fn()| {
            let heard = capture_announcements(|| {
                act();
                pump_events();
            });
            let text = |a: &crate::announce::RecordedAnnouncement| {
                let mark = if a.priority == Priority::High {
                    "!"
                } else {
                    ""
                };
                format!("{mark}{}", a.message)
            };
            heard.iter().map(text).collect::<Vec<_>>().join(" / ")
        };
        // Whether the main window shows, and the time.
        let steps = rows::<4>(
            "hidden  | 0 |                        |
             hidden  | 0 | Work 25m               | Focus: Work.
             hidden  | 1 | Work 25m               |
             hidden  | 2 | Work 25m pomodoro      | Pomodoro 2/4: Work.
             hidden  | 3 | Work 25m pomodoro      |
             hidden  | 4 | Work 25m paused        | Break: Work.
             hidden  | 5 | Work 25m paused        |
             hidden  | 6 | Work 25m short         | Pomodoro Break: Work.
             hidden  | 7 | Work 25m long          | Long Break: Work.
             hidden  | 8 | frozen                 | !Screen frozen.
             hidden  | 9 | frozen                 |
             visible | 9 | Work 25m               |
             hidden  | 9 | Work 25m               |
             hidden  | 9 | Work 25m, coach-focused | Focus: Work. Focused: Thesis.
             hidden  | 9 | Work 25m, coach-detour |
             hidden  | 9 | Work 25m, coach-away   |
             hidden  | 9 | coach-drift            | Drift detected: Thesis.
             hidden  | 9 | coach-detour           | Focused: Thesis.
             hidden  | 9 |                        | No active focus session.
             hidden  | 9 | offline                | !DeepWork service offline.",
        );
        let set = |blocks: &str| {
            let refused = ClientError::Refused {
                message: "connection refused".into(),
                code: None,
            };
            let status = if blocks == "offline" {
                Err(refused)
            } else {
                Ok(status(blocks))
            };
            store.set_status(status, true);
        };
        stop_clock(T);
        set("");
        let (mini, _) = mini_timer(&store);
        assert_eq!(said(&|| mini.show(false)), "");
        for [window, at, blocks, expected] in steps {
            stop_clock(T + at.parse::<f64>().unwrap());
            store.set_ui_visible(window == "visible");
            assert_eq!(said(&|| set(blocks)), expected, "{blocks} at {at}");
        }
        mini.hide(false);

        let (mini, _) = mini_timer(&Store::offline());
        assert_eq!(said(&|| mini.show(false)), "!DeepWork service offline.");
        mini.hide(false);
        pump_events();
    });
}
