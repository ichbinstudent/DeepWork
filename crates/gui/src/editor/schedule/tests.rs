use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;
use deepwork_core::protocol::BlockStatus;

use super::{
    PauseRowDisplay, TimeSpinState, compute_pause_row_display, format_hm, is_overnight_range,
    make_time_spin, parse_hm, pause_button_labels,
};
use crate::a11y;
use crate::util::FormError;

#[test]
fn parse_hm_accepts_valid_times() {
    assert_eq!(parse_hm("00:00", false), Ok(0));
    assert_eq!(parse_hm("00:01", false), Ok(1));
    assert_eq!(parse_hm("09:05", false), Ok(545));
    assert_eq!(parse_hm("9:05", false), Ok(545));
    assert_eq!(parse_hm(" 17:45 ", false), Ok(1065));
    assert_eq!(parse_hm("23:59", false), Ok(1439));
    assert_eq!(parse_hm("00:00", true), Ok(0));
    assert_eq!(parse_hm("23:59", true), Ok(1439));
    assert_eq!(parse_hm("24:00", true), Ok(1440));
    assert_eq!(format_hm(545), "09:05");
    assert_eq!(format_hm(1440), "24:00");
}

#[test]
fn parse_hm_rejects_24_00_for_start_and_out_of_range_times() {
    assert!(parse_hm("24:00", false).is_err());
    assert!(parse_hm("24:01", true).is_err());
    assert!(parse_hm("24:01", false).is_err());
    assert!(parse_hm("25:00", true).is_err());
    assert!(parse_hm("12:60", true).is_err());
    assert!(parse_hm("99:99", true).is_err());
}

#[test]
fn parse_hm_rejects_malformed_text() {
    for bad in [
        "", "   ", "09", "09:", ":30", "09:5", "009:00", "09:00:00", "-1:00", "+9:00", "ab:cd",
        "09.30", "noon",
    ] {
        assert!(parse_hm(bad, false).is_err(), "expected error for {bad:?}");
        assert!(parse_hm(bad, true).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn pause_button_labels_keep_visible_label_in_accessible_name() {
    let (visible_unpaused, a11y_unpaused) = pause_button_labels("Social Media", false);
    assert_eq!(visible_unpaused, "Pause schedule");
    assert_eq!(a11y_unpaused, "Pause schedule for Social Media");
    assert!(a11y_unpaused.starts_with(visible_unpaused));

    let (visible_paused, a11y_paused) = pause_button_labels("Social Media", true);
    assert_eq!(visible_paused, "Change…");
    assert_eq!(a11y_paused, "Change pause for Social Media");
    assert!(a11y_paused.starts_with("Change"));
}

#[test]
fn is_overnight_range_detects_cross_midnight_and_rejects_errors() {
    assert!(is_overnight_range(Ok(1320), Ok(360)));
    assert!(is_overnight_range(Ok(60), Ok(1)));

    assert!(!is_overnight_range(Ok(540), Ok(1020)));
    assert!(!is_overnight_range(Ok(540), Ok(1440)));
    assert!(!is_overnight_range(Ok(540), Ok(540)));
    assert!(!is_overnight_range(Ok(540), Ok(0)));
    assert!(!is_overnight_range(Err("bad"), Ok(360)));
    assert!(!is_overnight_range(Ok(1320), Err("bad")));
    assert!(!is_overnight_range(Err("bad"), Err("bad")));
}

fn scheduled_block(name: &str, lock: LockKind) -> BlockStatus {
    let mut b = BlockStatus::default();
    b.config.name = name.to_string();
    b.config.lock = lock;
    b.config.schedule_enabled = true;
    b.config.schedule = vec![[540, 1020]];
    b
}

#[test]
fn compute_pause_row_display_paused_state() {
    let now = 1_700_000_000.0;
    let paused_until = now + 7200.0;
    let next_start = now + 10_800.0;

    let mut block = scheduled_block("Social Media", LockKind::Password);
    block.schedule_paused_until = paused_until;
    block.next_weekly_start = Some(next_start);

    assert_eq!(
        compute_pause_row_display(&block, now),
        PauseRowDisplay {
            title: "Schedule paused",
            subtitle: format!("Next window: {}", format_time(next_start)),
            paused_pill_text: Some(format!("Paused until {}", format_time(paused_until))),
            show_committed_pill: false,
            show_skip_btn: false,
            skip_a11y_label: "Skip next scheduled window for Social Media".to_string(),
            pause_btn_label: "Change…",
            pause_a11y_label: "Change pause for Social Media".to_string(),
            show_pause_btn: true,
            show_resume_btn: true,
            resume_a11y_label: "Resume schedule for Social Media".to_string(),
        }
    );

    block.next_weekly_start = None;
    let display_no_next = compute_pause_row_display(&block, now);
    assert_eq!(display_no_next.subtitle, "Resumes automatically");
}

#[test]
fn compute_pause_row_display_commitment_locked_strict_state() {
    let now = 1_700_000_000.0;
    let next_start = now + 900.0;

    let mut block = scheduled_block("Deep Focus", LockKind::Strict);
    block.commitment_locked = true;
    block.next_sched_start = Some(next_start);

    assert_eq!(
        compute_pause_row_display(&block, now),
        PauseRowDisplay {
            title: "Schedule committed",
            subtitle: format!(
                "Starts at {} — locked in until the window ends",
                format_time(next_start)
            ),
            paused_pill_text: None,
            show_committed_pill: true,
            show_skip_btn: true,
            skip_a11y_label: "Skip next scheduled window for Deep Focus".to_string(),
            pause_btn_label: "Pause schedule",
            pause_a11y_label: "Pause schedule for Deep Focus".to_string(),
            show_pause_btn: true,
            show_resume_btn: false,
            resume_a11y_label: "Resume schedule for Deep Focus".to_string(),
        }
    );

    block.next_sched_start = None;
    let display_no_next = compute_pause_row_display(&block, now);
    assert_eq!(
        display_no_next.subtitle,
        "Starts soon — locked in until the window ends"
    );
}

#[test]
fn compute_pause_row_display_commitment_locked_non_strict_state() {
    let now = 1_700_000_000.0;
    let next_start = now + 900.0;

    let mut block = scheduled_block("News", LockKind::Password);
    block.commitment_locked = true;
    block.next_sched_start = Some(next_start);

    let display = compute_pause_row_display(&block, now);
    assert_eq!(display.title, "Schedule committed");
    assert_eq!(
        display.subtitle,
        format!(
            "Starts at {} — unlock required to pause or skip",
            format_time(next_start)
        )
    );
    assert_eq!(display.paused_pill_text, None);
    assert!(display.show_committed_pill);
    assert!(display.show_skip_btn);
    assert_eq!(display.pause_btn_label, "Pause schedule");
    assert!(display.show_pause_btn);
    assert!(!display.show_resume_btn);

    block.next_sched_start = None;
    assert_eq!(
        compute_pause_row_display(&block, now).subtitle,
        "Starts soon — unlock required to pause or skip"
    );
}

#[test]
fn compute_pause_row_display_default_state() {
    let now = 1_700_000_000.0;
    let next_start = now + 3600.0;

    let mut block = scheduled_block("Games", LockKind::None);
    block.schedule_paused_until = now; // expired pause falls through to default
    block.next_weekly_start = Some(next_start);
    // A one-off session before that isn't what "Skip next" skips.
    block.next_sched_start = Some(now + 60.0);

    assert_eq!(
        compute_pause_row_display(&block, now),
        PauseRowDisplay {
            title: "Temporary pause or skip",
            subtitle: format!("Next scheduled window: {}", format_time(next_start)),
            paused_pill_text: None,
            show_committed_pill: false,
            show_skip_btn: true,
            skip_a11y_label: "Skip next scheduled window for Games".to_string(),
            pause_btn_label: "Pause schedule",
            pause_a11y_label: "Pause schedule for Games".to_string(),
            show_pause_btn: true,
            show_resume_btn: false,
            resume_a11y_label: "Resume schedule for Games".to_string(),
        }
    );

    block.next_weekly_start = None;
    assert_eq!(
        compute_pause_row_display(&block, now).subtitle,
        "Pause until a date or skip the next occurrence without turning the schedule off."
    );
}

#[test]
fn time_spin_state_tracks_invalid_text_and_respects_formatting_guard() {
    let mut state = TimeSpinState::new(540);
    assert_eq!(state.raw_text, "09:00");
    assert!(!state.invalid_text);

    // User types invalid text: marked invalid and raw text preserved.
    assert!(state.on_user_changed("9am", false));
    assert_eq!(state.raw_text, "9am");
    assert!(state.invalid_text);

    // Programmatic formatting must not overwrite or clear the dirty invalid flag.
    state.formatting = true;
    assert!(!state.on_user_changed("09:00", false));
    state.formatting = false;
    assert_eq!(state.raw_text, "9am");
    assert!(state.invalid_text);

    // 24:00 is invalid for start time (allow_24 = false) and valid for end time.
    assert!(state.on_user_changed("24:00", false));
    assert!(state.invalid_text);
    assert!(state.on_user_changed("24:00", true));
    assert!(!state.invalid_text);

    // Committing a valid value clears invalid state and normalizes raw_text.
    assert!(state.on_user_changed("25:00", true));
    assert!(state.invalid_text);
    assert_eq!(state.commit_value(545), "09:05");
    assert_eq!(state.raw_text, "09:05");
    assert!(!state.invalid_text);
}

#[test]
fn time_spin_exposes_value_text_preserves_invalid_input_and_clears_on_step() {
    crate::util::tests::run_on_gtk_thread(|| {
        let err = FormError::unbound();
        let start = make_time_spin(540, 0, 1439, false, &err);
        let end = make_time_spin(1020, 1, 1440, true, &err);

        // Initial formatted ValueText matches HH:MM.
        assert_eq!(start.widget().text().as_str(), "09:00");
        assert_eq!(end.widget().text().as_str(), "17:00");
        crate::util::tests::assert_accessible_value_text(start.widget(), "09:00");
        crate::util::tests::assert_accessible_value_text(end.widget(), "17:00");

        // Stepping updates text and ValueText immediately.
        start.widget().spin(gtk::SpinType::StepForward, 5.0);
        assert_eq!(start.widget().text().as_str(), "09:05");
        crate::util::tests::assert_accessible_value_text(start.widget(), "09:05");

        // Invalid text survives GTK4 focus-out update() instead of silently reverting.
        for bad in ["9am", "25:00", "24:00"] {
            start.widget().set_text(bad);
            start.widget().update();
            assert_eq!(
                start.widget().text().as_str(),
                bad,
                "focus-out update() must not revert invalid text {bad:?}"
            );
            let msg = start
                .parse()
                .expect_err("invalid text should fail parse_hm on submit");
            err.set_for(start.widget(), msg);
            assert!(err.is_showing(msg));
            assert!(start.widget().has_css_class("error"));
            let accessible = start
                .widget()
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>();
            assert!(gtk::test_accessible_has_state(
                accessible,
                gtk::AccessibleState::Invalid
            ));
            assert!(gtk::test_accessible_has_relation(
                accessible,
                gtk::AccessibleRelation::ErrorMessage
            ));
        }

        // Stepping commits a valid time, updates ValueText, and clears the error.
        start.widget().spin(gtk::SpinType::StepForward, 5.0);
        assert_eq!(start.widget().text().as_str(), "09:10");
        assert_eq!(start.parse(), Ok(550));
        crate::util::tests::assert_accessible_value_text(start.widget(), "09:10");
        assert!(!err.widget().is_visible());
        assert!(!start.widget().has_css_class("error"));

        // Linking a visible format hint sets DescribedBy on both spin buttons.
        let hint = gtk::Label::new(Some(
            "Use 24-hour times such as 09:00 or 17:30. 24:00 ends at midnight.",
        ));
        a11y::set_described_by(start.widget(), &[hint.upcast_ref()]);
        a11y::set_described_by(end.widget(), &[hint.upcast_ref()]);
        for spin in [start.widget(), end.widget()] {
            let accessible = spin
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>();
            assert!(gtk::test_accessible_has_relation(
                accessible,
                gtk::AccessibleRelation::DescribedBy
            ));
        }
    });
}

#[test]
fn confirm_clear_schedule_cancel_restores_trigger_focus() {
    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let mut cfg = deepwork_core::model::BlockConfig {
            name: "Scheduled".into(),
            schedule_enabled: true,
            schedule: vec![[540, 1020]],
            ..Default::default()
        };
        let (ed, _) = crate::editor::Editor::new(&ctx, None, cfg.clone(), &cfg, None, true);
        let (group, _pause_row) = super::build_schedule_group(&ed);
        let page = adw::PreferencesPage::new();
        page.add(&group);
        ctx.window.set_content(Some(&page));
        ctx.window.present();
        crate::util::tests::pump_events();

        fn find_button(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
            if let Some(btn) = root.downcast_ref::<gtk::Button>()
                && btn.label().as_deref() == Some(label)
            {
                return Some(btn.clone());
            }
            let mut child = root.first_child();
            while let Some(c) = child {
                if let Some(found) = find_button(&c, label) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }

        let clear_btn = find_button(group.upcast_ref(), "Clear")
            .expect("Clear schedule preset button should exist");
        assert!(clear_btn.grab_focus());
        crate::util::tests::pump_events();
        assert!(crate::util::has_focus_within(&clear_btn));

        clear_btn.emit_clicked();
        crate::util::tests::pump_events();
        let dialog = ctx
            .window
            .visible_dialog()
            .expect("clear schedule AlertDialog should be visible");
        dialog.force_close();
        crate::util::tests::pump_events();

        assert!(
            crate::util::has_focus_within(&clear_btn),
            "canceling clear schedule AlertDialog should restore focus to Clear button"
        );
        cfg.schedule.clear();
        assert!(!ed.draft.borrow().config.schedule.is_empty());

        ctx.window.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn editor_queued_sessions_sig_detects_session_and_lock_changes() {
    use super::EditorQueuedSessionsSig;

    let s1 = 1_800_000_000.0;
    let s2 = s1 + 7200.0;
    let mut b = scheduled_block("Deep Work", LockKind::Password);
    b.upcoming_sessions = vec![[s1, s1 + 1800.0]];

    let sig1 = EditorQueuedSessionsSig::from_status(&b);
    assert_eq!(sig1, EditorQueuedSessionsSig::from_status(&b));

    // Adding a second queued session changes the signature.
    b.upcoming_sessions.push([s2, s2 + 3600.0]);
    let sig2 = EditorQueuedSessionsSig::from_status(&b);
    assert_ne!(sig1, sig2);

    // Changing lock state (settings_locked) changes the signature.
    b.settings_locked = true;
    let sig3 = EditorQueuedSessionsSig::from_status(&b);
    assert_ne!(sig2, sig3);

    // Switching from interactive to strict lock changes the signature.
    b.config.lock = LockKind::Strict;
    let sig4 = EditorQueuedSessionsSig::from_status(&b);
    assert_ne!(sig3, sig4);
}
