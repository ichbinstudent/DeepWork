use super::{describe_pause, parse_hm, time_field};
use crate::util::tests::{Find, assert_accessible_value_text, pump_events, run_on_gtk_thread};
use crate::util::{FormError, has_focus_within};
use crate::window::tests::{block, test_ctx};
use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::LockKind;

#[test]
fn reads_times_of_the_day() {
    for (text, start, end) in [
        ("00:00", Some(0), Some(0)),
        ("00:01", Some(1), Some(1)),
        ("9:05", Some(545), Some(545)),
        (" 17:45 ", Some(1065), Some(1065)),
        ("23:59", Some(1439), Some(1439)),
        ("24:00", None, Some(1440)),
    ] {
        assert_eq!(
            (parse_hm(text, false).ok(), parse_hm(text, true).ok()),
            (start, end),
            "{text}"
        );
    }
    let bad =
        "|   |09|09:|:30|09:5|009:00|09:00:00|-1:00|+9:00|ab:cd|09.30|noon|24:01|25:00|12:60|99:99";
    for text in bad.split('|') {
        assert!(
            parse_hm(text, false).is_err() && parse_hm(text, true).is_err(),
            "{text:?}"
        );
    }
}

#[test]
fn describes_whether_the_schedule_is_paused_or_committed() {
    const NOW: f64 = 1_700_000_000.0;
    let (soon, later) = (NOW + 900.0, NOW + 10_800.0);
    let [soon_text, later_text, paused_text] = [soon, later, NOW + 7200.0].map(format_time);
    let paused = Some(format!("Paused until {paused_text}"));
    let anytime =
        "Pause until a date or skip the next occurrence without turning the schedule off.";
    let weekly = format!("Next window: {later_text}");
    let next = format!("Next scheduled window: {later_text}");
    let strict = format!("Starts at {soon_text} — locked in until the window ends");
    let password = format!("Starts at {soon_text} — unlock required to pause or skip");
    // The next window of any kind, which can be a one-off session, and the next
    // one of the schedule, which "Skip next" skips.
    let (is_next, none) = ((Some(soon), Some(later)), (None, None));
    use LockKind::{Password, Strict};
    for (paused_for, commitment, (next_start, next_weekly), title, text, pill) in [
        (
            7200.0,
            None,
            is_next,
            "Schedule paused",
            weekly.as_str(),
            paused.clone(),
        ),
        (
            7200.0,
            Some(Password),
            none,
            "Schedule paused",
            "Resumes automatically",
            paused,
        ),
        (
            0.0,
            Some(Strict),
            is_next,
            "Schedule committed",
            &strict,
            None,
        ),
        (
            0.0,
            Some(Strict),
            none,
            "Schedule committed",
            "Starts soon — locked in until the window ends",
            None,
        ),
        (
            0.0,
            Some(Password),
            is_next,
            "Schedule committed",
            &password,
            None,
        ),
        (
            0.0,
            Some(Password),
            none,
            "Schedule committed",
            "Starts soon — unlock required to pause or skip",
            None,
        ),
        // The end of a pause that's over.
        (0.0, None, is_next, "Temporary pause or skip", &next, None),
        (0.0, None, none, "Temporary pause or skip", anytime, None),
    ] {
        let mut block = block("blk", "Social Media");
        block.config_mut().schedule_enabled = true;
        block.config_mut().schedule = vec![[540, 1020]];
        block.config_mut().lock = commitment.unwrap_or(LockKind::None);
        block.commitment_locked = commitment.is_some();
        block.schedule_paused_until = NOW + paused_for;
        (block.next_sched_start, block.next_weekly_start) = (next_start, next_weekly);
        assert_eq!(describe_pause(&block, NOW), (title, text.to_string(), pill));
    }
}

#[test]
fn time_fields_keep_bad_text_until_the_next_step() {
    run_on_gtk_thread(|| {
        let error = FormError::unbound();
        let (start, end) = (
            time_field(540, false, &error),
            time_field(1020, true, &error),
        );
        let shows = |field: &gtk::SpinButton, text| {
            assert_eq!(field.text(), text);
            assert_accessible_value_text(field, text);
        };
        shows(&start, "09:00");
        shows(&end, "17:00");
        for (bad, next) in [("9am", "09:05"), ("25:00", "09:10"), ("24:00", "09:15")] {
            // Leaving the field.
            start.set_text(bad);
            start.update();
            assert_eq!(start.text(), bad);
            error.set_for(&start, "No time");
            assert!(error.is_showing("No time") && start.has_css_class("error"));
            assert!(start.relates(gtk::AccessibleRelation::ErrorMessage));
            start.spin(gtk::SpinType::StepForward, 5.0);
            shows(&start, next);
            assert!(!error.widget().is_visible() && !start.has_css_class("error"));
        }
        end.set_text("24:00");
        end.update();
        assert_eq!((end.value(), end.text().as_str()), (1440.0, "24:00"));
    });
}

#[test]
fn clearing_the_schedule_needs_a_yes() {
    run_on_gtk_thread(|| {
        let mut block = block("blk", "Social");
        block.config_mut().schedule_enabled = true;
        block.config_mut().schedule = vec![[540, 1020]];
        let ctx = test_ctx([block.clone()]);
        let page = ctx.edit(&block);
        ctx.open();
        let (clear, times) = (
            page.button("Clear"),
            page.with_class::<gtk::Widget>("schedule-card"),
        );
        let is_empty = || {
            page.titled::<adw::SwitchRow>("Block on a schedule")
                .subtitle()
                .unwrap()
                == "No times selected"
        };
        assert!(clear.grab_focus() && times.is_visible());
        clear.emit_clicked();
        pump_events();
        ctx.alert("Clear schedule?").force_close();
        pump_events();
        assert!(has_focus_within(&clear) && !is_empty());
        clear.emit_clicked();
        pump_events();
        ctx.alert("Clear schedule?").press("Clear");
        pump_events();
        assert!(is_empty());
    });
}
