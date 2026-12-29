use deepwork_core::coach::{
    CoachMoment, CoachMood, CoachStatus, CoachStrictness, CoachTarget, TargetKind,
};
use deepwork_core::model::Settings;
use deepwork_core::protocol::{ExtensionStatus, Status};
use deepwork_core::testing::temp_dir;

use super::settings::SemanticRows;
use super::*;
use crate::coach::semantic::tests::{coach_without_model, install_model};
use crate::util::has_focus_within;
use crate::util::tests::{
    Find, assert_accessible_label, assert_accessible_value_text, enter, run_on_gtk_thread, wait_for,
};
use crate::window::tests::{block, status, test_ctx};

fn page(ctx: &Rc<Ctx>, was_introduced: bool) -> Rc<CoachPage> {
    prefs::save_coach_introduced(was_introduced);
    let page = CoachPage::new(ctx);
    ctx.window.set_content(Some(&page.root));
    page
}

fn introduced_page(ctx: &Rc<Ctx>) -> Rc<CoachPage> {
    page(ctx, true)
}

fn session(minutes_ago: f64) -> CoachStatus {
    let started_at = deepwork_core::now() - minutes_ago * 60.0;
    CoachStatus {
        session_id: "c1".into(),
        intent: "Write the <first> chapter".into(),
        started_at,
        planned_end_at: started_at + 3600.0,
        desktop_tracking_available: true,
        ..CoachStatus::default()
    }
}

/// A status in which the browser extension has been seen.
fn seeing(coach: Option<CoachStatus>) -> Status {
    let extension =
        make!(ExtensionStatus, connected: true, last_seen_secs: 5, browsers: ["Firefox"]);
    make!(Status, ..status(1, []), extension: extension, coach: coach)
}

fn shows(page: &CoachPage, status: Status) {
    page.ctx.store.set_status(Ok(status), false);
}

#[test]
fn the_coach_introduces_itself_in_a_few_steps() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = page(&ctx, false);
        ctx.open();
        let next = |label: &str| {
            assert_eq!(page.setup.next.label().as_deref(), Some(label));
            page.setup.next.emit_clicked();
        };
        let says = |line: &str| assert_eq!(page.talk.line.label(), line);
        says("Hi! I'm your focus coach.");
        assert_eq!(page.stage.get(), Some(Stage::Setup));
        let hidden = widgets![page.start.root, page.live.root, page.settings.widget()];
        assert!(hidden.iter().all(|part| !part.get_visible()));

        next("Let's go");
        assert!(page.root.says("Step 1 of 3"));
        says("May I see which website is in front?");
        let mut old = seeing(None);
        old.extension.version = Some("0.6.0".into());
        shows(&page, old);
        says("Your browser still has my old extension.");
        assert!(page.root.says("An old version is connected"));
        shows(&page, seeing(None));
        says("I can see your browser. Perfect!");
        assert!(page.root.says("Connected: Firefox"));

        next("Next");
        assert!(page.root.says("Step 2 of 3"));
        says("Shall I understand titles, too?");
        page.root.press("Back");
        says("I can see your browser. Perfect!");
        next("Next");
        next("Next");

        assert!(page.root.says("Step 3 of 3"));
        says("How strict do you want me to be?");
        assert!(page.root.check("Normal").is_active());
        prefs::save_mini_timer_auto_show(false);
        assert!(page.setup.stay_in_view.is_active());
        next("Done");
        assert!(prefs::load_coach_introduced() && prefs::load_mini_timer_auto_show());
        prefs::save_mini_timer_auto_show(false);
        assert_eq!(page.stage.get(), Some(Stage::Start));
        assert!(!page.setup.root.get_visible() && page.settings.widget().get_visible());
        assert!(has_focus_within(&page.start.goal));
    });
}

#[test]
fn the_introduction_can_be_skipped_and_shown_again() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = page(&ctx, false);
        page.root.press("Not now");
        assert_eq!(page.stage.get(), Some(Stage::Start));
        assert!(prefs::load_coach_introduced() && !prefs::load_mini_timer_auto_show());

        let show = page.root.titled::<adw::ActionRow>("Introduction");
        show.press("Show");
        assert_eq!(page.stage.get(), Some(Stage::Setup));
        // A session counts more.
        shows(&page, seeing(Some(session(1.0))));
        assert_eq!(page.stage.get(), Some(Stage::Live));
    });
}

#[test]
fn a_session_needs_a_goal_and_the_rest_is_a_click() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([block("social", "Social & Co")]);
        let page = introduced_page(&ctx);
        let form = &page.start;
        page.root.press("Start session");
        assert!(
            page.root
                .says("Tell me your goal first. A few words are enough.")
        );

        enter(&form.goal, " Chapter 1 ");
        assert!(
            !page
                .root
                .says("Tell me your goal first. A few words are enough.")
        );
        let chip = |text: &str| {
            form.root
                .get(|b: &gtk::ToggleButton| b.label().as_deref() == Some(text))
        };
        chip("Writing").set_active(true);
        assert_eq!(form.tag.text(), "Writing");
        chip("Coding").set_active(true);
        assert!(!chip("Writing").is_active());
        assert_eq!(form.tag.text(), "Coding");
        chip("Coding").set_active(false);
        assert_eq!(form.tag.text(), "");
        enter(&form.tag, "writing");
        assert!(chip("Writing").is_active());

        chip("1.5 hours").set_active(true);
        assert_eq!(form.duration.value(), 90.0);
        form.duration.set_value(50.0);
        assert!(!chip("1.5 hours").is_active());

        form.root.check("Social &amp; Co").set_active(true);
        // It stays ticked when something else changes.
        ctx.store
            .show(2, [block("social", "Social & Co"), block("news", "News")]);
        let setup = form.setup().unwrap();
        assert_eq!(setup.intent, "Chapter 1");
        assert_eq!(setup.workflow_tag.as_deref(), Some("writing"));
        assert_eq!(setup.duration_minutes, 50);
        assert_eq!(setup.block_ids, ["social"]);
    });
}

#[test]
fn a_running_session_shows_how_it_goes_and_what_the_coach_noticed() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = introduced_page(&ctx);
        let live = &page.live;
        let moment = |n: u32| CoachMoment {
            at: f64::from(n) * 60.0,
            mood: CoachMood::Concerned,
            text: format!("Moment <{n}>"),
        };
        let mut coach = session(15.0);
        coach.moments = (1..=7).map(moment).collect();
        shows(&page, seeing(Some(coach.clone())));
        assert_eq!(page.stage.get(), Some(Stage::Live));
        assert!(!page.start.root.get_visible() && !page.earlier.group.get_visible());
        assert!(live.root.says("Write the <first> chapter"));
        assert!(live.root.says("100% focused"));
        let done = live.root.only::<gtk::ProgressBar>().fraction();
        assert!((done - 0.25).abs() < 0.01, "{done}");
        assert!(!live.blind_spot.row.get_visible());

        let titles = || {
            let rows = live.log.all::<adw::ActionRow>();
            rows.iter()
                .map(|row| row.title().to_string())
                .collect::<Vec<_>>()
        };
        let latest = [
            "Moment <7>",
            "Moment <6>",
            "Moment <5>",
            "Moment <4>",
            "Moment <3>",
        ];
        assert_eq!(titles(), latest);
        live.root.only::<gtk::ToggleButton>().set_active(true);
        assert_eq!(titles().len(), 7);

        // What it can't see.
        coach.desktop_tracking_available = false;
        shows(&page, seeing(Some(coach.clone())));
        assert!(live.root.says("I only see your browser here"));
        let mut old = seeing(Some(coach.clone()));
        old.extension.version = Some("0.6.0".into());
        shows(&page, old);
        assert!(live.root.says("Your browser still has my old extension"));
        assert!(live.root.button("Set Up").get_visible());
        let blind = make!(Status, ..status(1, []), coach: Some(coach));
        shows(&page, blind);
        assert!(live.root.says("I can't see your websites"));

        shows(&page, seeing(None));
        assert_eq!(page.stage.get(), Some(Stage::Start));
    });
}

#[test]
fn what_was_used_last_can_be_marked_only_while_the_rules_dont_know_it() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = introduced_page(&ctx);
        let live = &page.live;
        let update = |markable: Option<&str>| {
            let mut coach = session(1.0);
            coach.markable_target = markable.map(|key| CoachTarget {
                kind: TargetKind::Domain,
                key: key.into(),
            });
            shows(&page, seeing(Some(coach)));
        };
        update(None);
        ctx.open();
        assert!(!live.mark_row.is_visible());
        update(Some("a&b.example"));
        assert!(live.mark_row.is_visible());
        assert_eq!(live.mark_row.title(), "a&b.example");
        assert_accessible_label(&live.mark_btn, "a&b.example distracts me");

        wait_for(|| live.mark_btn.is_mapped());
        assert!(live.mark_btn.grab_focus());
        update(None);
        assert!(!live.mark_row.is_visible() && has_focus_within(&live.stop));
    });
}

#[test]
fn earlier_sessions_help_with_the_next_one() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let page = introduced_page(&ctx);
        assert!(!page.earlier.last.row.get_visible() && !page.insights.widget.get_visible());
        let last = PostSessionReview {
            intent: "Chapter 1".into(),
            workflow_tag: Some("writing".into()),
            ended_at: deepwork_core::now() - 60.0,
            focus_secs: 1500,
            focus_ratio: 0.9,
            ..PostSessionReview::default()
        };
        let insights = CoachInsights {
            days: 30,
            sessions: 2,
            ..CoachInsights::default()
        };
        page.know(Known {
            insights: Some(insights),
            last: Some(last),
        });
        assert!(page.insights.widget.get_visible());
        assert_eq!(page.talk.line.label(), "What's next?");
        assert!(page.root.says("Last session: 25 min of focus, 90%"));
        assert_accessible_label(&page.earlier.carry_on, "Carry on with Chapter 1");
        page.root.press("Carry on");
        assert_eq!(page.start.goal.text(), "Chapter 1");
        assert_eq!(page.start.tag.text(), "writing");

        shows(&page, seeing(Some(session(1.0))));
        assert!(!page.insights.widget.get_visible());
        shows(&page, seeing(None));
        assert!(page.insights.widget.get_visible());
    });
}

#[test]
fn every_step_fits_into_a_narrow_window() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([block("social", "Social")]);
        let page = page(&ctx, false);
        let fits = |what: &str| {
            let (width, ..) = page.root.measure(gtk::Orientation::Horizontal, -1);
            assert!(width <= 296, "{what}: {width}");
        };
        for _ in 0..4 {
            fits(&page.talk.line.label());
            page.setup.next.emit_clicked();
        }
        assert_eq!(page.stage.get(), Some(Stage::Start));
        fits("start");
        shows(&page, seeing(Some(session(1.0))));
        fits("live");
    });
}

#[cfg(unix)]
mod with_service {
    use std::sync::{Arc, Mutex};

    use deepwork_core::protocol::{Request, Response};
    use deepwork_core::testing::MockDaemon;

    use super::*;
    use crate::store::Store;
    use crate::window::tests::{ctx_with, with_service};

    #[test]
    fn the_form_starts_a_session_and_the_coach_looks_back() {
        run_on_gtk_thread(|| {
            let log = Arc::new(Mutex::new(Vec::new()));
            let (_daemon, ctx) = with_service(
                &block("work", "Work"),
                with!([log], move |_, request| match request {
                    Request::StartCoachSession { setup } if setup.intent == "no" => {
                        Response::err("Not today")
                    }
                    Request::StartCoachSession { setup } => {
                        log.lock().unwrap().push(setup);
                        Response::ok(session(0.0))
                    }
                    Request::CoachInsights { .. } => Response::ok(CoachInsights {
                        sessions: 2,
                        ..CoachInsights::default()
                    }),
                    Request::CoachReview { .. } => Response::ok(Some(PostSessionReview {
                        intent: "Chapter 1".into(),
                        ..PostSessionReview::default()
                    })),
                    _ => Response::ok(()),
                }),
            );
            let page = introduced_page(&ctx);
            wait_for(|| page.insights.widget.is_visible() && page.root.says("Chapter 1"));

            enter(&page.start.goal, "no");
            page.root.press("Start session");
            wait_for(|| page.root.says("Not today"));
            enter(&page.start.goal, "Chapter 2");
            page.root.press("Start session");
            wait_for(|| page.start.goal.text().is_empty());
            let started = log.lock().unwrap().pop().unwrap();
            assert_eq!(started.intent, "Chapter 2");
            assert_eq!((started.duration_minutes, started.workflow_tag), (45, None));
        });
    }

    #[test]
    fn the_strictness_is_saved_where_the_slider_comes_to_rest() {
        run_on_gtk_thread(|| {
            let saved = Arc::new(Mutex::new(Vec::new()));
            let daemon = MockDaemon::start(with!([saved], move |request| {
                let mut saved = saved.lock().unwrap();
                match request {
                    Request::Status { .. } => {
                        let level = saved.last().copied().unwrap_or_default();
                        Response::ok(status_with_strictness(level))
                    }
                    Request::SetSettings { settings } if saved.len() < 2 => {
                        saved.push(settings.coach_strictness);
                        Response::ok(())
                    }
                    _ => Response::err("Disk full"),
                }
            }));
            let store = Rc::new(Store::with_client(daemon.client()));
            let first = status_with_strictness(CoachStrictness::Lenient);
            let ctx = ctx_with(store, first);
            let slider = Strictness::new(&ctx);
            let saved = || saved.lock().unwrap().clone();

            // Older news don't move it back until it's saved.
            slider.scale.set_value(1.0);
            slider.scale.set_value(2.0);
            slider.shows(2.0, "Strict", STRICT);
            let older = status_with_strictness(CoachStrictness::Lenient);
            ctx.store.set_status(Ok(older), false);
            slider.shows(2.0, "Strict", STRICT);
            wait_for(|| {
                ctx.store.status().unwrap().settings.coach_strictness == CoachStrictness::Strict
            });
            assert_eq!(saved(), [CoachStrictness::Strict]);

            slider.scale.set_value(0.0);
            wait_for(|| saved().len() == 2);
            assert_eq!(saved()[1], CoachStrictness::Lenient);
            slider.scale.set_value(1.0);
            wait_for(|| slider.page.says("Disk full"));
            slider.shows(0.0, "Lenient", LENIENT);
        });
    }
}

/// The slider for how strict Focus Coach is, and the text next to it.
struct Strictness {
    page: gtk::Widget,
    scale: gtk::Scale,
}

impl Strictness {
    fn new(ctx: &Rc<Ctx>) -> Self {
        let page = introduced_page(ctx).root.clone().upcast();
        let scale = gtk::Widget::only(&page);
        Self { page, scale }
    }

    #[track_caller]
    fn shows(&self, position: f64, name: &str, times: &str) {
        assert_eq!(self.scale.value(), position);
        assert_accessible_value_text(&self.scale, name);
        assert!(self.page.says(times), "{times}");
    }
}

const LENIENT: &str = "A hint after 4 min on a distraction, a question after 7 min";
const NORMAL: &str = "A hint after 2 min on a distraction, a question after 3 min 30 s";
const STRICT: &str = "A hint after 1 min on a distraction, a question after 1 min 45 s";

fn status_with_strictness(coach_strictness: CoachStrictness) -> Status {
    let settings = make!(Settings, coach_strictness: coach_strictness);
    make!(Status, ..status(1, []), settings: settings)
}

#[test]
fn the_strictness_follows_the_service_and_says_what_it_does() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let slider = Strictness::new(&ctx);
        assert_accessible_label(&slider.scale, "Strictness");
        for (level, position, name, times) in [
            (CoachStrictness::Normal, 1.0, "Normal", NORMAL),
            (CoachStrictness::Strict, 2.0, "Strict", STRICT),
            (CoachStrictness::Lenient, 0.0, "Lenient", LENIENT),
        ] {
            let status = status_with_strictness(level);
            ctx.store.set_status(Ok(status), false);
            slider.shows(position, name, times);
        }

        let promise = "After 4 min on a distraction I'll give you a hint, after 7 min I'll ask.";
        assert!(slider.page.says(promise));
    });
}

#[test]
fn the_language_model_is_downloaded_first_and_then_titles_can_be_rated() {
    run_on_gtk_thread(|| {
        let (ctx, folder) = (test_ctx([]), temp_dir());
        let rows = |semantic| {
            let rows = SemanticRows::new(&ctx, &semantic);
            let list = gtk::ListBox::new();
            for row in [
                rows.switch.upcast_ref::<gtk::Widget>(),
                rows.model.upcast_ref(),
            ] {
                list.append(row);
            }
            ctx.window.set_content(Some(&list));
            rows
        };
        let shows = |rows: &SemanticRows, summary: &str, action: &str| {
            let summary_shown = rows.model.subtitle().unwrap_or_default();
            assert_eq!(
                (summary_shown.as_str(), rows.button.label().as_deref()),
                (summary, Some(action))
            );
        };

        // Its source doesn't answer.
        let first = rows(coach_without_model(&folder));
        shows(
            &first,
            "Needed for this: 33 MB from huggingface.co",
            "Download",
        );
        assert_accessible_label(&first.button, "Download the language model");
        assert!(!first.switch.is_sensitive() && !first.switch.is_active());
        first.button.emit_clicked();
        shows(&first, "Downloading… 0 of 33 MB", "Cancel");
        assert_accessible_label(&first.button, "Cancel the download");
        wait_for(|| first.button.label().as_deref() == Some("Download"));
        assert!(first.error.widget().get_visible());

        install_model(&folder);
        let semantic = coach_without_model(&folder);
        let second = rows(semantic.clone());
        shows(&second, "Downloaded, 33 MB", "Delete");
        assert!(second.switch.is_sensitive() && !second.switch.is_active());
        second.switch.set_active(true);
        assert!(semantic.is_on());
        second.button.emit_clicked();
        shows(
            &second,
            "Needed for this: 33 MB from huggingface.co",
            "Download",
        );
        assert!(!second.switch.is_sensitive() && !second.switch.is_active());
        assert!(!semantic.is_on() && !folder.exists());
    });
}
