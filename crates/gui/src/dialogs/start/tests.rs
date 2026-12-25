use super::confirm::{describe_locks, strict_question};
use super::pomodoro::{DEFAULT, describe, minutes_for, override_for, why_locked};
use super::session::Checklist;
use super::single_block::{End, Which, later_window};
use crate::announce::capture_announcements;
use crate::util::tests::{pump_events, run_on_gtk_thread};
use crate::util::{has_focus_within, vbox};
use adw::prelude::*;
use deepwork_core::model::{BlockConfig, LockKind, MAX_SESSION_MINUTES, PomodoroOverride};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::until::{LocalDateTimeTarget, default_until_target};
use deepwork_core::{format_duration, format_time};
use std::collections::BTreeSet;

const NOW: f64 = 1_800_000_000.0;

fn block(name: &str, lock: LockKind, site: &str) -> BlockStatus {
    let config = make!(BlockConfig, name: name, lock: lock, websites: [site]);
    make!(BlockStatus, id: name, config: config)
}

#[test]
fn sessions_can_start_later() {
    let in_an_hour = default_until_target(NOW, 60, None);
    let start = in_an_hour.resolve().unwrap();
    let after_start = |minutes| default_until_target(start, minutes, None);
    let end = after_start(90);
    for (chosen, expected) in [
        (End::After(45), start + 2700.0),
        (End::At(end), end.resolve().unwrap()),
    ] {
        assert_eq!(later_window(NOW, in_an_hour, chosen), Ok((start, expected)));
    }

    let february_30 = LocalDateTimeTarget {
        year: 2027,
        month: 2,
        day: 30,
        hour: 10,
        minute: 0,
    };
    let long_ago = default_until_target(NOW - 7200.0, 1, None);
    let (future, length) = (
        "Choose a start time in the future",
        "Pick a duration between 1 minute and 30 days",
    );
    for (now, from, end, which, why) in [
        (NOW, february_30, End::After(30), Which::Start, ""),
        (NOW, long_ago, End::After(30), Which::Start, future),
        (start, in_an_hour, End::After(30), Which::Start, future),
        (NOW, in_an_hour, End::After(0), Which::Start, length),
        (
            NOW,
            in_an_hour,
            End::After(MAX_SESSION_MINUTES + 1),
            Which::Start,
            length,
        ),
        (NOW, in_an_hour, End::At(february_30), Which::End, ""),
        (NOW, in_an_hour, End::At(in_an_hour), Which::End, ""),
        (
            NOW,
            in_an_hour,
            End::At(after_start(MAX_SESSION_MINUTES + 120)),
            Which::End,
            "",
        ),
    ] {
        let error = later_window(now, from, end).unwrap_err();
        assert!(error.0 == which && error.1.contains(why), "{error:?}");
    }
}

#[test]
fn describes_what_the_locks_of_a_session_mean() {
    use LockKind::{Hardcore, Password, Random, Strict};
    let lock = |name, lock| block(name, lock, "");
    let (none, random, password) = (
        lock("Social", LockKind::None),
        lock("News", Random),
        lock("Mail", Password),
    );
    let (strict, hardcore) = (lock("Video & Clips", Strict), lock("Games <All>", Hardcore));
    for (chosen, title, text, is_locked) in [
        (&[][..], "No blocks selected", "", false),
        (&[&none], "No lock", "whenever you want", false),
        (
            &[&none, &random],
            "Includes locked blocks",
            "1 selected block will require",
            true,
        ),
        (
            &[&random, &password],
            "Includes locked blocks",
            "2 selected blocks will require",
            true,
        ),
        (
            &[&none, &random, &strict],
            "Includes Strict lock",
            "Strict (Video & Clips) cannot",
            true,
        ),
        (
            &[&none, &strict, &hardcore],
            "Includes Hardcore lock",
            "Hardcore (Games <All>) cannot",
            true,
        ),
    ] {
        let shown = describe_locks(chosen);
        assert_eq!((shown.0, shown.2), (title, is_locked));
        assert!(shown.1.contains(text), "{}", shown.1);
    }
}

#[test]
fn asks_before_strict_blocks_start() {
    let none = block("Social Media", LockKind::None, "");
    let random = block("News", LockKind::Random, "");
    let strict = block("Video Sites", LockKind::Strict, "");
    let hardcore = block("Games", LockKind::Hardcore, "");
    let ask = |blocks: &[&BlockStatus], minutes, extending| {
        let blocks: Vec<_> = blocks.iter().map(|b| (*b).clone()).collect();
        strict_question(&blocks, minutes, extending, NOW)
    };
    assert_eq!(ask(&[&none, &random], 60, false), None);
    let (two, uses) = (
        "Start session with hardcore blocks?",
        "“Games” uses Hardcore lock and will",
    );
    let stays = format!(
        "a locked block that will stay locked for {}",
        format_duration(5400.0)
    );
    let until = format!("until {}", format_time(NOW + 5400.0));
    for (blocks, minutes, extending, heading, button, texts) in [
        (
            &[&strict][..],
            60,
            false,
            "Start strict block?",
            "Start Block",
            ["“Video Sites” uses", "60 seconds after"],
        ),
        (
            &[&hardcore],
            30,
            true,
            "Extend hardcore block?",
            "Add Time",
            [uses, "cannot be taken away"],
        ),
        (
            &[&none, &random, &hardcore],
            90,
            false,
            "Start session with hardcore block?",
            "Start Session",
            ["• “Games” (Hardcore)", &stays],
        ),
        (
            &[&none, &strict],
            90,
            false,
            "Start session with strict block?",
            "Start Session",
            ["• “Video Sites” (Strict)", &until],
        ),
        (
            &[&none, &strict, &hardcore],
            120,
            false,
            two,
            "Start Session",
            [
                "• “Video Sites” (Strict)\n• “Games” (Hardcore)",
                "2 locked blocks",
            ],
        ),
    ] {
        let question = ask(blocks, minutes, extending).unwrap();
        assert_eq!((question.0.as_str(), question.2), (heading, button));
        assert!(
            texts.iter().all(|t| question.1.contains(t)),
            "{}",
            question.1
        );
        assert!(!question.1.contains("Social Media"));
    }
}

#[test]
fn rounds_of_work_have_breaks_between_them() {
    let short = PomodoroOverride {
        long_break_length: 0,
        long_break_every: 0,
        ..DEFAULT
    };
    // The long break comes after the fourth and the eighth round.
    for (rhythm, rounds, minutes) in [
        (DEFAULT, 0, 0),
        (DEFAULT, 1, 25),
        (DEFAULT, 4, 4 * 25 + 3 * 5),
        (DEFAULT, 5, 5 * 25 + 3 * 5 + 15),
        (DEFAULT, 8, 8 * 25 + 6 * 5 + 15),
        (DEFAULT, 9, 9 * 25 + 6 * 5 + 2 * 15),
        (short, 5, 5 * 25 + 4 * 5),
    ] {
        assert_eq!(minutes_for(rhythm, rounds), minutes, "{rounds}");
    }
    assert_eq!(describe(short), "25m focus · 5m break");
    assert_eq!(describe(DEFAULT), "25m focus · 5m break · 15m long every 4");

    // Only what differs from the block is sent.
    let config = make!(BlockConfig, break_every: 25, break_length: 5);
    let (without, with) = (BlockStatus::default(), make!(BlockStatus, config: config));
    for (block, wanted, change) in [
        (&without, false, None),
        (&without, true, Some(DEFAULT)),
        (&with, true, None),
        (&with, false, Some(PomodoroOverride::disabled())),
    ] {
        assert_eq!(override_for(block, wanted, DEFAULT), change);
    }
}

#[test]
fn locked_blocks_cannot_get_breaks() {
    // More breaks would weaken a locked block, but there can always be less.
    let settings = make!(BlockStatus, settings_locked: true);
    let committed = make!(BlockStatus, commitment_locked: true, settings_locked: true);
    let running = make!(BlockStatus, active: true, locked: true);
    for (block, is_on, reason) in [
        (&BlockStatus::default(), false, None),
        (&settings, false, Some("settings are protected")),
        (&settings, true, None),
        (&committed, false, Some("committed schedule")),
        (&running, false, Some("while running")),
        (&running, true, None),
    ] {
        let why = why_locked(block, is_on);
        assert_eq!(why.is_some(), reason.is_some());
        assert!(why.is_none_or(|why| why.contains(reason.unwrap())));
    }
}

#[test]
fn the_checklist_counts_moves_the_focus_and_announces() {
    run_on_gtk_thread(|| {
        let blocks = [
            ("Work", "slack.com"),
            ("Study", "slack.com"),
            ("Social", "reddit.com"),
        ];
        let blocks = blocks.map(|(name, site)| block(name, LockKind::None, site));
        let content = vbox(8).build();
        let list = Checklist::new(&blocks, &content);
        assert_eq!(list.summary.accessible_role(), gtk::AccessibleRole::Status);
        let window = adw::Window::builder().content(&content).build();
        list.connect(weak!([list], || list.refresh(true)));
        list.refresh(false);
        window.present();
        pump_events();
        let (all, clear, search) = (&list.select_all, &list.clear, &list.search);
        let shows = |text: &str, can_select_all, can_clear| {
            assert_eq!(list.summary.label(), text);
            assert_eq!(
                (all.is_sensitive(), clear.is_sensitive()),
                (can_select_all, can_clear),
                "{text}"
            );
        };
        // Pressing a button turns it off, and moves the focus to the other.
        let press = |button: &gtk::Button, other: &gtk::Widget, text: &str| {
            assert!(button.grab_focus());
            let heard = capture_announcements(|| button.emit_clicked());
            let heard: Vec<_> = heard
                .iter()
                .map(|a| (a.message.as_str(), a.priority))
                .collect();
            assert_eq!(heard, [(text, gtk::AccessibleAnnouncementPriority::Medium)]);
            assert!(!button.is_sensitive() && has_focus_within(other));
        };
        shows("0 of 3 selected", true, false);
        press(all, clear.upcast_ref(), "3 of 3 selected");
        press(clear, all.upcast_ref(), "0 of 3 selected");
        search.set_text("slack");
        shows("0 of 3 selected", true, false);
        press(all, clear.upcast_ref(), "2 of 3 selected");
        let chosen: BTreeSet<_> = list.chosen().iter().map(|b| b.id.clone()).collect();
        assert_eq!(chosen, BTreeSet::from(["Study".into(), "Work".into()]));
        search.set_text("");
        shows("2 of 3 selected", true, true);
        search.set_text("reddit");
        shows("2 of 3 selected (2 hidden)", true, true);
        press(all, clear.upcast_ref(), "3 of 3 selected (2 hidden)");
        search.set_text("zzzz");
        shows("3 of 3 selected (3 hidden)", false, true);
        press(clear, search.upcast_ref(), "0 of 3 selected");
        shows("0 of 3 selected", false, false);
        window.close();
    });
}
