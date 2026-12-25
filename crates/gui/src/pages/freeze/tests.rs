use super::schedule::ScheduleSection;
use super::state::*;
use crate::announce::capture_announcements;
use crate::util::tests::{Find, assert_accessible_level, pump_events, run_on_gtk_thread};
use crate::window::tests::test_ctx;
use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::format_time;
use deepwork_core::model::{Settings, minute_of_week, validate_freeze_schedule};
use deepwork_core::protocol::{
    ErrorCode, FreezeBlockGuard, FreezeBlockGuardReason as Reason, FreezeGuardStatus, Status,
};
use gtk::{AccessibleAnnouncementPriority as Priority, AccessibleRole, Align};
#[cfg(unix)]
use {
    crate::store::Store,
    crate::util::tests::wait_for,
    deepwork_core::protocol::{Capabilities, Request, Response},
    deepwork_core::testing::MockDaemon,
    std::rc::Rc,
    std::sync::{Arc, Mutex},
};

const NOW: f64 = 1_800_000_000.0;

fn at(minutes: f64) -> f64 {
    NOW + minutes * 60.0
}

/// Freezes in 15 minutes and in 3 hours, for an hour each.
fn settings() -> Settings {
    let minute = minute_of_week(NOW) as u32;
    let freeze_schedule = [[minute + 15, minute + 75], [minute + 180, minute + 240]];
    make!(Settings, freeze_schedule: freeze_schedule, freeze_schedule_enabled: true)
}

/// Which block prevents weaker schedules, and which one skipping.
fn guards(weaken: Option<(&str, Reason)>, skip: Option<(&str, Reason)>) -> FreezeGuardStatus {
    let guard = |guard: Option<(&str, _)>| {
        guard.map(|(name, reason)| FreezeBlockGuard {
            block_name: name.into(),
            reason,
        })
    };
    let (weaken_blocked_by, skip_blocked_by) = (guard(weaken), guard(skip));
    FreezeGuardStatus {
        weaken_blocked_by,
        skip_blocked_by,
        ..Default::default()
    }
}

#[test]
fn suggested_schedules_are_valid() {
    for (name, ranges) in schedule_presets() {
        assert_eq!(validate_freeze_schedule(&ranges).unwrap(), ranges, "{name}");
    }
}

#[test]
fn says_when_the_next_freeze_is() {
    let [first, end, second] = [15.0, 75.0, 180.0].map(|minutes| format_time(at(minutes)));
    let soon = "Scheduled freeze starting soon";
    let skipped = format!("Skipped until {end} · resumes {second}");
    for (skip_until, now, title, subtitle, is_skipped, is_soon) in [
        (
            0.0,
            -60.0,
            "Next scheduled freeze",
            format!("Starts {first} (in 1 h 15 min)"),
            false,
            false,
        ),
        (
            0.0,
            -45.0,
            soon,
            format!("Starts {first} (in 1 h)"),
            false,
            true,
        ),
        (
            0.0,
            0.0,
            soon,
            format!("Starts {first} (in 15 min)"),
            false,
            true,
        ),
        (
            at(75.0),
            0.0,
            "Next freeze skipped",
            skipped.clone(),
            true,
            false,
        ),
        (at(75.0), 30.0, "Next freeze skipped", skipped, true, false),
    ] {
        let next = next_freeze(&settings(), skip_until, at(now)).unwrap();
        assert_eq!((next.title, next.subtitle), (title, subtitle));
        assert_eq!((next.is_skipped, next.is_soon), (is_skipped, is_soon));
    }
    let off = make!(Settings, ..settings(), freeze_schedule_enabled: false);
    let empty = make!(Settings, ..settings(), freeze_schedule: vec![]);
    assert!(
        [off, empty]
            .iter()
            .all(|settings| next_freeze(settings, 0.0, NOW).is_none())
    );
}

#[test]
fn says_what_prevents_changes() {
    use Reason::{Active, Locked, Unknown};
    let paused = "so weakening edits to the freeze schedule are paused. Strengthening edits are still allowed.";
    let both = "weakening edits and skipping the next freeze are paused. Strengthening edits are still allowed.";
    let (active, locked) = (Some(("Work", Active)), Some(("Work", Locked)));
    for (weaken, skip, expected) in [
        (None, None, None),
        (active, None, Some(format!("“Work” is currently active, {paused}"))),
        (Some(("Work", Unknown)), None, Some(format!("“Work” is locked, {paused}"))),
        (None, locked, Some("“Work” is locked, so skipping the next freeze is paused right now.".into())),
        // One block that prevents both is named once.
        (active, locked, Some(format!("“Work” is locked — {both}"))),
        (locked, active, Some(format!("“Work” is locked — {both}"))),
        (active, active, Some(format!("“Work” is currently active — {both}"))),
        (
            active,
            Some(("Social", Locked)),
            Some("Weakening edits are paused while “Work” is currently active, and skipping is paused while “Social” is locked. Strengthening edits are still allowed.".into()),
        ),
    ] {
        let mut guard = guards(weaken, skip);
        let notice = |guard: &_, is_cooling_down| guard_notice(guard, is_cooling_down);
        let warning = expected.map(|text| ("dialog-warning-symbolic", text));
        assert_eq!(notice(&guard, false), warning);
        // Shortly before a freeze, changes also take a cooldown. Once it runs,
        // that's no news.
        guard.imminent_cooldown_required = true;
        assert_eq!(notice(&guard, true), warning);
        let upfront = notice(&guard, false).unwrap();
        match (weaken, skip) {
            (None, None) => {
                assert_eq!(upfront.0, "alarm-symbolic");
                assert!(upfront.1.contains("a 30-second pre-freeze cooldown before"));
            }
            (None, Some(_)) => {
                let text = upfront.1.strip_prefix(&warning.unwrap().1).unwrap();
                assert_eq!(text, " Weakening edits require a 30-second pre-freeze cooldown.");
            }
            _ => assert_eq!(Some(upfront), warning),
        }
    }
}

#[test]
fn asks_before_the_schedule_gets_weaker() {
    let base = make!(Settings, freeze_schedule: [[60, 180]], freeze_schedule_enabled: true);
    let off = make!(Settings, ..base.clone(), freeze_schedule_enabled: false);
    let ranges = |of: &Settings, ranges: &[[u32; 2]]| make!(Settings, ..of.clone(), freeze_schedule: ranges.to_vec());
    for (old, new, expected) in [
        (&base, off.clone(), Some("Disable freeze schedule?")),
        (
            &base,
            ranges(&base, &[[60, 120]]),
            Some("Shorten freeze schedule?"),
        ),
        (&base, ranges(&base, &[[60, 180], [300, 360]]), None),
        (&off, base.clone(), None),
        (&off, ranges(&off, &[]), None),
    ] {
        let question = weakening_question(old, &new).map(|[heading, ..]| heading);
        assert_eq!(question, expected);
    }
}

#[test]
fn describes_the_cooldown_and_the_time_after_it() {
    let over = |left| {
        (
            format!("Pre-freeze cooldown complete — retry now (expires in {left})."),
            true,
        )
    };
    let active = |left| {
        (
            format!("Pre-freeze cooldown active — try again in {left}."),
            false,
        )
    };
    for (until, expected) in [
        (12.2, Some(active("13 seconds"))),
        (0.5, Some(active("1 second"))),
        (0.0, Some(over("60 seconds"))),
        (-5.0, Some(over("55 seconds"))),
        (-60.0, None),
        (-NOW, None),
    ] {
        assert_eq!(describe_cooldown(NOW + until, NOW), expected, "{until}");
    }
}

#[test]
fn the_top_has_a_heading_and_a_decorative_icon() {
    run_on_gtk_thread(|| {
        let root = super::hero::HeroSection::new().root;
        let icon: gtk::Image = root.only();
        assert_eq!(icon.icon_name().as_deref(), Some("dw-snowflake-symbolic"));
        assert_eq!((icon.pixel_size(), icon.halign()), (64, Align::Center));
        assert_eq!(icon.accessible_role(), AccessibleRole::Presentation);
        let title: gtk::Label = root.with_class("title-1");
        assert_eq!(
            (title.label().as_str(), title.halign()),
            ("Freeze", Align::Center)
        );
        assert_eq!(title.accessible_role(), AccessibleRole::Heading);
        assert_accessible_level(&title, 1);
    });
}

#[test]
fn announces_the_start_and_the_end_of_a_cooldown() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let section = ScheduleSection::new(&ctx);
        let shown = &section.cooldown.widget;
        assert_eq!(shown.accessible_role(), AccessibleRole::Status);
        ctx.window.set_content(Some(&section.root));
        ctx.window.present();
        pump_events();
        let now = deepwork_core::now();
        let cooldown = Some("Pre-freeze cooldown active — try again in 30 seconds.");
        let ended = "Freeze schedule cooldown ended. You can now change or skip the schedule.";
        for (until, later, expected) in [
            (0.0, 0.0, None),
            (now + 30.0, 0.0, cooldown),
            (now + 30.0, 1.0, None),
            (0.0, 120.0, Some(ended)),
            (0.0, 121.0, None),
        ] {
            let heard = capture_announcements(|| section.set_cooldown(until, now + later));
            let heard: Vec<_> = heard
                .iter()
                .map(|a| (a.message.as_str(), a.priority))
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|text| (*text, Priority::Medium))
                .collect();
            assert_eq!(heard, expected);
            assert_eq!(shown.get_visible(), until > 0.0);
        }
        // A refused change shows the cooldown as well; other errors are shown as such.
        let refused = |code| {
            Err(ClientError::Refused {
                code: Some(code),
                message: "Wait 30 seconds.".into(),
            })
        };
        let status = make!(Status, freeze_exit_cooldown_until: now + 30.0);
        ctx.store.set_status(Ok(status), false);
        section.finish(refused(ErrorCode::Cooldown), "Saved");
        assert!(shown.get_visible() && !section.error.widget().get_visible());
        section.finish(refused(ErrorCode::InvalidInput), "Saved");
        assert!(section.root.says("Wait 30 seconds."));
    });
}

#[test]
fn locked_blocks_prevent_skipping_but_not_restoring() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let section = ScheduleSection::new(&ctx);
        assert_eq!(
            section.guard.widget.accessible_role(),
            AccessibleRole::Status
        );
        let guard = Some(("Deep Focus", Reason::Locked));
        let mut status = make!(Status, settings: settings(), freeze_guard: guards(guard, guard));
        for (skip_until, is_skipped) in [(0.0, false), (at(75.0), true)] {
            status.freeze_skip_until = skip_until;
            section.update(&status, true, NOW);
            assert!(section.root.is_sensitive() && section.guard.widget.get_visible());
            assert_eq!(section.skip.get_visible(), !is_skipped);
            assert!(!section.skip.is_sensitive());
            assert!(
                section
                    .skip
                    .tooltip_text()
                    .unwrap()
                    .starts_with("“Deep Focus” is locked")
            );
            assert_eq!(section.restore.get_visible(), is_skipped);
            assert!(section.restore.is_sensitive());
        }
        // While the computer is frozen, or if it can't be, there is nothing to do.
        section.update(&status, false, NOW);
        assert!(!section.root.is_sensitive() && !section.guard.widget.get_visible());
        assert!(!section.skip.is_mapped());
    });
}

/// The app with a service that takes over settings, except while it `fails`.
#[cfg(unix)]
struct Page {
    _daemon: MockDaemon,
    ctx: crate::window::tests::TestCtx,
    page: gtk::Widget,
    status: Arc<Mutex<Status>>,
}

#[cfg(unix)]
impl Page {
    fn new(fails: bool) -> Self {
        let status = make!(
            Status, version: deepwork_core::VERSION, now: deepwork_core::now(),
            capabilities: Capabilities::all("Linux"), config_version: 1,
        );
        let status = Arc::new(Mutex::new(status));
        let daemon = MockDaemon::start(with!([status], move |request| {
            let mut status = status.lock().unwrap();
            match request {
                Request::Status { .. } => return Response::ok(status.clone()),
                _ if fails => return Response::err("Disk full"),
                Request::SetSettings { settings } => status.settings = settings,
                Request::ResumeFreezeSchedule => status.freeze_skip_until = 0.0,
                _ => return Response::err("Not here"),
            }
            status.config_version += 1;
            Response::ok(())
        }));
        let store = Rc::new(Store::with_client(daemon.client()));
        let first = status.lock().unwrap().clone();
        let ctx = crate::window::tests::ctx_with(store, first);
        ctx.open();
        ctx.go("freeze");
        let page = ctx.window.stack_page("freeze");
        Self {
            _daemon: daemon,
            ctx,
            page,
            status,
        }
    }

    /// Changes the settings elsewhere.
    fn set(&self, ranges: &[[u32; 2]], enabled: bool) {
        let mut status = self.status.lock().unwrap();
        status.settings =
            make!(Settings, freeze_schedule: ranges.to_vec(), freeze_schedule_enabled: enabled);
        status.config_version += 1;
        self.ctx.store.set_status(Ok(status.clone()), false);
    }

    fn switch(&self) -> adw::SwitchRow {
        self.page.titled("Freeze on a schedule")
    }

    /// The schedule that is shown, whether it's on, and whether it can be saved.
    #[track_caller]
    fn shows(&self, schedule: &str, is_on: bool, can_save: bool) {
        let switch = self.switch();
        assert_eq!(
            (switch.subtitle().unwrap().as_str(), switch.is_active()),
            (schedule, is_on)
        );
        for button in ["Save schedule", "Reset"] {
            assert_eq!(
                self.page.button(button).is_sensitive(),
                can_save,
                "{button}"
            );
        }
    }
}

#[cfg(unix)]
const LUNCH: &str = "Weekdays 12:00–13:00";
#[cfg(unix)]
const NONE: &str = "No times selected";

#[cfg(unix)]
#[test]
fn changes_wait_until_they_are_saved_or_reset() {
    run_on_gtk_thread(|| {
        let page = Page::new(false);
        page.shows(NONE, false, false);
        page.page.press("Lunch 12–13");
        page.shows(LUNCH, false, true);
        page.page.press("Clear");
        page.shows(NONE, false, false);
        page.switch().set_active(true);
        page.page.press("Lunch 12–13");
        page.shows(LUNCH, true, true);
        page.page.press("Reset");
        page.shows(NONE, false, false);

        page.switch().set_active(true);
        page.page.press("Lunch 12–13");
        page.page.press("Save schedule");
        page.shows(LUNCH, true, false);
        wait_for(|| page.status.lock().unwrap().settings.freeze_schedule_enabled);
        wait_for(|| {
            page.ctx
                .store
                .status()
                .unwrap()
                .settings
                .freeze_schedule_enabled
        });
        pump_events();
        page.shows(LUNCH, true, false);

        // Shorter schedules need a yes.
        page.page.press("Clear");
        page.page.press("Save schedule");
        pump_events();
        page.ctx.alert("Shorten freeze schedule?").force_close();
        pump_events();
        page.shows(NONE, true, true);
        assert_eq!(
            page.status.lock().unwrap().settings.freeze_schedule.len(),
            5
        );
    });
}

#[cfg(unix)]
#[test]
fn changes_from_elsewhere_do_not_replace_a_draft() {
    run_on_gtk_thread(|| {
        let page = Page::new(false);
        let [bedtime, weeknights, lunch, _] = schedule_presets().map(|(_, ranges)| ranges);
        page.set(&lunch, true);
        page.shows(LUNCH, true, false);
        page.page.press("Weeknights 23–07");
        let shown = page.switch().subtitle().unwrap();
        page.shows(&shown, true, true);
        page.set(&bedtime, false);
        page.shows(&shown, true, true);
        // The same change was made elsewhere.
        page.set(&weeknights, true);
        page.shows(&shown, true, false);
    });
}

#[cfg(unix)]
#[test]
fn a_schedule_that_was_not_saved_stays() {
    run_on_gtk_thread(|| {
        let page = Page::new(true);
        page.switch().set_active(true);
        page.page.press("Lunch 12–13");
        page.page.press("Save schedule");
        page.shows(LUNCH, true, false);
        wait_for(|| page.page.says("Disk full"));
        page.shows(LUNCH, true, true);
        assert!(
            page.status
                .lock()
                .unwrap()
                .settings
                .freeze_schedule
                .is_empty()
        );
    });
}

#[cfg(unix)]
#[test]
fn restoring_a_freeze_that_would_run_now_needs_a_yes() {
    run_on_gtk_thread(|| {
        let page = Page::new(false);
        page.status.lock().unwrap().freeze_skip_until = deepwork_core::now() + 3600.0;
        // All day, except for a gap 12 hours away.
        let minute = minute_of_week(deepwork_core::now()) as u32;
        let gap = (minute + 720) % 1440;
        let days = (0..7).flat_map(|day| {
            [
                [day * 1440, day * 1440 + gap],
                [day * 1440 + gap + 30, day * 1440 + 1440],
            ]
        });
        let days: Vec<_> = days.collect();
        page.set(&days, true);
        page.page.press("Restore scheduled freeze");
        pump_events();
        let alert = page.ctx.alert("Restore active freeze window?");
        assert!(
            alert
                .body()
                .contains("will lock your computer immediately until")
        );
        alert.press("Restore & Lock Now");
        wait_for(|| page.status.lock().unwrap().freeze_skip_until == 0.0);
    });
}
