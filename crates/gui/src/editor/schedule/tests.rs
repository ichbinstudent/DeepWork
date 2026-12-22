use adw::prelude::*;

use super::{TimeSpinState, format_hm, make_time_spin, parse_hm, pause_button_labels};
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
            "Use 24-hour HH:MM format (00:00 to 23:59 start, 00:01 to 24:00 end)",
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
