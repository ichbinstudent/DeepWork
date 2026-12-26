use deepwork_core::coach::{DayPart, DayPartFocus, DriftEntryCount, TagFocusSpan, TargetKind};

use super::*;
use crate::util::number_row;
use crate::util::tests::{Find, assert_accessible_label, run_on_gtk_thread};
use crate::window::tests::test_ctx;

fn insights() -> CoachInsights {
    let tag = |tag: &str, focus_span_secs| TagFocusSpan {
        workflow_tag: tag.into(),
        sessions: 6,
        focus_span_secs,
    };
    CoachInsights {
        days: 30,
        sessions: 12,
        focus_span_secs: Some(33 * 60),
        tags: vec![tag("writing", Some(41 * 60)), tag("admin", None)],
        top_entries: vec![DriftEntryCount {
            target_kind: TargetKind::Domain,
            target_key: "reddit.com".into(),
            count: 9,
        }],
        day_parts: vec![DayPartFocus {
            part: DayPart::Morning,
            sessions: 7,
            focus_ratio: 0.914,
        }],
    }
}

/// The title, subtitle, and value of each row.
fn rows(part: &Part) -> Vec<[String; 3]> {
    let rows = part.list.all::<adw::ActionRow>().into_iter();
    rows.map(|row| {
        let value: gtk::Label = row.with_class("numeric");
        let subtitle = row.subtitle().unwrap_or_default();
        [row.title().into(), subtitle.into(), value.label().into()]
    })
    .collect()
}

#[test]
fn the_section_shows_only_what_is_known() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let section = InsightsSection::new(&ctx);
        assert!(!section.widget.get_visible());
        section.show(&CoachInsights::default());
        assert!(!section.widget.get_visible());

        let few = CoachInsights {
            days: 30,
            sessions: 2,
            ..CoachInsights::default()
        };
        section.show(&few);
        assert!(section.widget.get_visible());
        let description = section.spans.group.description().unwrap();
        assert!(
            description.ends_with("2 so far in the last 30 days."),
            "{description}"
        );
        assert!(!section.spans.list.get_visible());
        assert!(!section.entries.group.get_visible() && !section.day_parts.group.get_visible());

        section.show(&insights());
        let description = section.spans.group.description().unwrap();
        assert_eq!(description, "12 sessions in the last 30 days");
        let about = "Usual time at the computer after the start of a session";
        assert_eq!(
            rows(&section.spans),
            [
                ["Focus until the first distraction", about, "33m"],
                ["#writing", "6 sessions", "41m"],
                ["#admin", "6 sessions", "No distraction"],
            ]
        );
        assert_eq!(rows(&section.entries), [["reddit.com", "", "9 times"]]);
        assert_eq!(
            rows(&section.day_parts),
            [["Morning", "7 sessions", "91% focus"]]
        );
        assert!(section.entries.group.get_visible() && section.day_parts.group.get_visible());

        section.show(&few);
        assert_eq!(rows(&section.spans), [[""; 3]; 0]);
    });
}

#[test]
fn the_start_dialog_suggests_as_long_as_the_focus_lasts() {
    run_on_gtk_thread(|| {
        let tag = adw::EntryRow::new();
        let duration = number_row(1.0, 600.0, 5.0);
        duration.set_value(45.0);
        let hint = DurationHint::new(&tag, &duration);
        let shown = || {
            let title = hint.row.title().to_string();
            hint.row.get_visible().then_some(title)
        };
        assert_eq!(shown(), None);
        hint.show(insights());
        let overall = "Your focus usually lasts about 35 min";
        assert_eq!(shown().as_deref(), Some(overall));
        tag.set_text("Writing");
        let writing = "In #writing sessions, your focus usually lasts about 40 min";
        assert_eq!(shown().as_deref(), Some(writing));
        tag.set_text("Admin");
        assert_eq!(shown(), None);

        tag.set_text("Writing");
        assert_accessible_label(&hint.use_it, "Set the duration to 40 minutes");
        hint.row.press("Use 40 min");
        assert_eq!(duration.value(), 40.0);
        assert_eq!(shown(), None);
        duration.set_value(60.0);
        assert_eq!(shown().as_deref(), Some(writing));
    });
}
