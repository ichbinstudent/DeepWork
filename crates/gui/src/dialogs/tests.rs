use super::apps::*;
use super::confirm::DialogPhase;
use super::lists::*;
use super::start::*;
use super::undo_grace::{UndoGracePhase, describe_undo_grace};
use super::unlock::*;
use super::{choose_app_with_lists, dialog_box, dialog_shell, dialog_shell_with_footer};
use crate::announce::capture_announcements;
use crate::apps::{AppEntry, LazyIcon};
use crate::util::tests::{Find, assert_accessible_level, pump_events, run_on_gtk_thread, wait_for};
use crate::util::{self, AsyncFocusGuard, has_focus_within, rebuild_listbox, set_control_name};
use crate::window::{CustomListRefreshGuard, tests::test_ctx};
use adw::prelude::*;
use deepwork_core::lists::{LISTS, RemoteListFetch};
use deepwork_core::model::{
    AppMode, BlockConfig, CustomList, LockKind, MAX_WEBSITES, PomodoroOverride,
};
use deepwork_core::protocol::{BlockStatus, ExitCooldownAction, UnlockScope};
use deepwork_core::{format_duration, format_time};
use gtk::AccessibleRole;
use gtk::{AccessibleAnnouncementPriority as Priority, AccessibleRelation, AccessibleState};
use std::rc::Rc;

#[test]
fn undo_grace_transitions_from_active_to_warning_to_expired() {
    use LockKind::{Hardcore, Strict};
    use UndoGracePhase::{Active, Expired, Warning};
    let until = 1_800_000_060.0;
    for (until, left, lock, phase, countdown, details) in [
        (
            until,
            42.3,
            Strict,
            Active,
            "43s",
            ["43 seconds", "strict lock"],
        ),
        (until, 20.1, Strict, Active, "21s", ["21 seconds", ""]),
        (until, 20.0, Strict, Warning, "20s", ["20 seconds", ""]),
        (
            until,
            10.2,
            Hardcore,
            Warning,
            "11s",
            ["11 seconds", "hardcore lock"],
        ),
        (until, 0.2, Strict, Warning, "1s", ["1 second left", ""]),
        (until, 0.0, Strict, Expired, "Locked", ["now locked", ""]),
        (0.0, -5.0, Hardcore, Expired, "Locked", ["now locked", ""]),
    ] {
        let grace = describe_undo_grace(until, 1_800_000_060.0 - left, lock);
        assert_eq!(
            (&grace.phase, grace.countdown.as_str()),
            (&phase, countdown)
        );
        assert_eq!(grace.can_undo, phase != Expired);
        assert!(
            details.iter().all(|d| grace.detail.contains(d)),
            "{}",
            grace.detail
        );
        let priority = if phase == Active {
            Priority::Medium
        } else {
            Priority::High
        };
        assert_eq!(grace.priority, priority);
    }
}

type Begin = fn(&mut DialogPhase) -> bool;
const BEGIN: [(Begin, DialogPhase); 3] = [
    (DialogPhase::begin_confirm, DialogPhase::ConfirmInFlight),
    (DialogPhase::begin_extend, DialogPhase::ExtendInFlight),
    (DialogPhase::begin_restart, DialogPhase::RestartInFlight),
];

#[test]
fn dialog_phase_blocks_concurrent_confirm_extend_and_restart() {
    let mut phase = DialogPhase::Idle;
    for (begin, in_flight) in BEGIN {
        assert!(!phase.is_busy() && phase.should_cancel_on_close());
        assert!(begin(&mut phase));
        assert_eq!(phase, in_flight);
        assert!(phase.is_busy() && phase.should_cancel_on_close());
        assert!(BEGIN.iter().all(|(begin, _)| !begin(&mut phase)));
        assert_eq!(phase, in_flight);
        phase.finish_idle();
        assert_eq!(phase, DialogPhase::Idle);
    }
}

#[test]
fn dialog_phase_cancel_on_close_only_before_completion_or_cancel() {
    // Nothing changes a phase that is final.
    let is_final = |mut phase: DialogPhase| {
        let before = phase;
        assert!(!phase.is_busy() && !phase.should_cancel_on_close());
        assert!(BEGIN.iter().all(|(begin, _)| !begin(&mut phase)));
        phase.finish_idle();
        phase.mark_canceled();
        assert_eq!(phase, before);
    };
    let mut completed = DialogPhase::ConfirmInFlight;
    completed.finish_success();
    assert_eq!(completed, DialogPhase::Completed);
    is_final(completed);
    for mut phase in BEGIN
        .map(|(_, in_flight)| in_flight)
        .into_iter()
        .chain([DialogPhase::Idle])
    {
        assert!(phase.should_cancel_on_close());
        phase.mark_canceled();
        assert_eq!(phase, DialogPhase::Canceled);
        is_final(phase);
    }
}

fn block(id: &str, name: &str, lock: LockKind) -> BlockStatus {
    make!(BlockStatus, id: id, config: make!(BlockConfig, name: name, lock: lock))
}

#[test]
fn build_strict_start_confirmation_handles_single_and_multi_block_selections() {
    let unlocked = &block("u1", "Social Media", LockKind::None);
    let random = &block("r1", "News", LockKind::Random);
    let strict = &block("s1", "Video Sites", LockKind::Strict);
    let hardcore = &block("h1", "Games", LockKind::Hardcore);
    let build = |blocks: &[&BlockStatus], minutes, extend| {
        build_strict_start_confirmation(blocks, minutes, extend, 1_800_000_000.0)
    };
    assert!(build(&[unlocked, random], 60, false).is_none());
    let time = format_duration(90.0 * 60.0);
    let (one, both): (&[_], &[_]) = (&[unlocked, random, hardcore], &[unlocked, strict, hardcore]);
    let (start, session) = ("Start Block", "Start Session");
    for (blocks, minutes, extend, heading, label, texts) in [
        (
            &[strict][..],
            60,
            false,
            "Start strict block?",
            start,
            &["Video Sites", "60 seconds"][..],
        ),
        (
            &[hardcore],
            30,
            true,
            "Extend hardcore block?",
            "Add Time",
            &["Games"],
        ),
        (
            one,
            90,
            false,
            "Start session with hardcore block?",
            session,
            &["• “Games” (Hardcore)", &time],
        ),
        (
            both,
            120,
            false,
            "Start session with hardcore blocks?",
            session,
            &[
                "• “Video Sites” (Strict)",
                "• “Games” (Hardcore)",
                "2 locked blocks",
            ],
        ),
    ] {
        let ask = build(blocks, minutes, extend).unwrap();
        assert_eq!(
            (ask.heading.as_str(), ask.confirm_label.as_str()),
            (heading, label)
        );
        assert!(texts.iter().all(|t| ask.body.contains(t)), "{}", ask.body);
        assert!(!ask.body.contains("Social Media"));
    }
}

#[test]
fn start_dialog_pomodoro_rounds_and_override_logic() {
    let pomo = DEFAULT_SESSION_POMODORO;
    // The long break comes after the fourth and the eighth round.
    for (rounds, minutes) in [
        (0, 0),
        (1, 25),
        (4, 4 * 25 + 3 * 5),
        (5, 5 * 25 + 3 * 5 + 15),
        (8, 8 * 25 + 6 * 5 + 15),
        (9, 9 * 25 + 6 * 5 + 2 * 15),
    ] {
        assert_eq!(pomodoro_rounds_minutes(pomo, rounds), minutes, "{rounds}");
    }
    let short = PomodoroOverride {
        break_every: 25,
        break_length: 5,
        long_break_length: 0,
        long_break_every: 0,
    };
    assert_eq!(pomodoro_rounds_minutes(short, 5), 5 * 25 + 4 * 5);
    assert_eq!(format_pomodoro_rhythm(short), "25m focus · 5m break");
    assert_eq!(
        format_pomodoro_rhythm(pomo),
        "25m focus · 5m break · 15m long every 4"
    );

    // Only what differs from the block is sent.
    let without = BlockStatus::default();
    assert_eq!(start_pomodoro_override(&without, false, pomo), None);
    assert_eq!(start_pomodoro_override(&without, true, pomo), Some(pomo));
    let config = make!(BlockConfig, break_every: 25, break_length: 5);
    let with = make!(BlockStatus, config: config);
    assert_eq!(start_pomodoro_override(&with, true, pomo), None);
    let disabled = Some(PomodoroOverride::disabled());
    assert_eq!(start_pomodoro_override(&with, false, pomo), disabled);
}

#[test]
fn start_dialog_pomodoro_switch_lock_reason_guards_locked_blocks() {
    // More breaks would weaken a locked block, but there can always be less.
    let settings = make!(BlockStatus, settings_locked: true);
    let committed = make!(BlockStatus, commitment_locked: true, settings_locked: true);
    let running = make!(BlockStatus, active: true, locked: true);
    for (block, extend, on, reason) in [
        (&BlockStatus::default(), false, false, None),
        (&BlockStatus::default(), true, false, None),
        (&settings, false, false, Some("settings are protected")),
        (&settings, false, true, None),
        (&committed, false, false, Some("committed schedule")),
        (&running, true, false, Some("while running")),
        (&running, true, true, None),
    ] {
        let given = pomodoro_switch_lock_reason(block, extend, on);
        assert_eq!(given.is_some(), reason.is_some());
        assert!(given.is_none_or(|g| g.contains(reason.unwrap())));
    }
}

#[test]
fn custom_list_website_editor_disables_tab_capture_and_links_heading() {
    run_on_gtk_thread(|| {
        let initial = "example.com\n0.0.0.0\tads.example.com";
        let (heading, view, scroller) = build_website_editor(initial);
        assert!(!view.accepts_tab());
        assert!(view.relates(AccessibleRelation::LabelledBy));
        assert_eq!(scroller.child().as_ref(), Some(view.upcast_ref()));
        assert_eq!(heading.accessible_role(), AccessibleRole::Heading);
        assert_eq!(
            heading.label(),
            "Websites (one per line, or paste hosts / adblock rules)"
        );
        assert!(heading.has_css_class("heading"));
        assert_eq!(heading.xalign(), 0.0);
        assert!(gtk::test_accessible_has_property(
            &heading,
            gtk::AccessibleProperty::Level
        ));

        // Tabs in pasted hosts files stay.
        let buffer = view.buffer();
        let text = || buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        assert_eq!(text(), initial);
        buffer.set_text("127.0.0.1\ttracker.example.com");
        assert_eq!(text(), "127.0.0.1\ttracker.example.com");
    });
}

#[test]
fn announcements_of_loaded_and_found_apps() {
    for (count, tab, text) in [
        (0, "installed", "No installed apps found"),
        (1, "running", "Loaded 1 running app"),
        (12, "installed", "Loaded 12 installed apps"),
    ] {
        assert_eq!(format_apps_loaded_announcement(count, tab), text);
    }
    for (count, others, tab, text) in [
        (5, 0, "installed", "Loaded 5 installed apps"),
        (
            0,
            2,
            "installed",
            "No selectable installed apps found, 2 unavailable",
        ),
        (
            1,
            3,
            "running",
            "Loaded 1 selectable running app, 3 unavailable",
        ),
        (
            4,
            2,
            "installed",
            "Loaded 4 selectable installed apps, 2 unavailable",
        ),
    ] {
        assert_eq!(
            format_allow_apps_loaded_announcement(count, others, tab),
            text
        );
    }
    for (count, others, tab, text) in [
        (2, 0, "installed", "2 matching installed apps"),
        (
            0,
            1,
            "installed",
            "No matching selectable installed apps, 1 unavailable app shown",
        ),
        (
            0,
            3,
            "installed",
            "No matching selectable installed apps, 3 unavailable apps shown",
        ),
        (1, 2, "running", "1 matching running app, 2 unavailable"),
        (
            3,
            1,
            "installed",
            "3 matching installed apps, 1 unavailable",
        ),
    ] {
        assert_eq!(format_allow_search_announcement(count, others, tab), text);
    }
    assert_eq!(
        format_unavailable_section_title(3),
        "Unavailable in allow-only mode (3)"
    );
}

#[test]
fn format_allow_subtitles_avoid_raw_sandbox_prefixes_and_jargon() {
    for (path, subtitle) in [
        (
            "flatpak:org.mozilla.firefox",
            "Flatpak · org.mozilla.firefox",
        ),
        ("snap:obsidian_obsidian", "Snap · obsidian"),
        (
            "snap:chromium_chromedriver",
            "Snap · chromium (chromedriver)",
        ),
        ("/usr/bin/firefox", "/usr/bin/firefox"),
    ] {
        assert_eq!(format_allow_subtitle(path), subtitle);
    }
    let unavailable = LINUX_ALLOW_UNAVAILABLE_SUBTITLE.to_lowercase();
    for jargon in ["flatpak:", "snap:", "root-owned", "executable"] {
        assert!(!unavailable.contains(jargon));
    }
}

fn app(name: &str) -> AppEntry {
    let rule = name.to_lowercase();
    AppEntry {
        name: name.into(),
        icon: LazyIcon::none(),
        rules: vec![rule.clone()],
        allow_path: None,
        detail: rule,
    }
}

#[test]
fn paged_entries_filters_case_insensitively_and_slices_pages() {
    let apps = ["Firefox", "Discord", "Steam", "Firejail", "Thunderbird"]
        .map(app)
        .to_vec();
    let haystacks = Rc::new(apps.iter().map(|a| a.name.to_lowercase()).collect());
    let mut paged = PagedEntries::new(apps, haystacks);
    let next = |paged: &mut PagedEntries, count: usize, names: &[&str], left: usize| {
        let (all, page) = paged.take_next_page(count);
        assert_eq!(
            page.iter()
                .map(|&i| all[i].name.as_str())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!((paged.has_more(), paged.remaining()), (left > 0, left));
    };
    assert_eq!(paged.reset_filter(""), 5);
    assert_eq!((paged.has_more(), paged.remaining()), (true, 5));
    next(&mut paged, 2, &["Firefox", "Discord"], 3);
    next(&mut paged, 2, &["Steam", "Firejail"], 1);
    next(&mut paged, 2, &["Thunderbird"], 0);
    next(&mut paged, 2, &[], 0);
    // Back to the first page of the same matches.
    paged.reset_materialized();
    assert_eq!((paged.has_more(), paged.remaining()), (true, 5));
    next(&mut paged, 1, &["Firefox"], 4);
    assert_eq!(paged.reset_filter("FIRE"), 2);
    assert_eq!((paged.has_more(), paged.remaining()), (true, 2));
    next(&mut paged, 5, &["Firefox", "Firejail"], 0);
    assert_eq!(paged.reset_filter("nonexistent"), 0);
    next(&mut paged, 2, &[], 0);
}

#[test]
fn format_after_unlock_toast_includes_scope_block_name_and_grace() {
    for (scope, text) in [
        (
            UnlockScope::Session,
            "Session unlocked for “Deep Focus” (5 minutes)",
        ),
        (
            UnlockScope::Settings,
            "Settings unlocked for “Deep Focus” (15 minutes)",
        ),
    ] {
        assert_eq!(format_after_unlock_toast(scope, "Deep Focus"), text);
        assert!(text.contains(scope.label()) && text.contains(scope.grace_label()));
    }
}

fn domains(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("s{i}.example")).collect()
}

#[test]
fn truncate_fetched_domains_caps_at_max_websites() {
    for (count, over) in [(3, 0), (MAX_WEBSITES, 0), (MAX_WEBSITES + 7, 7)] {
        let TruncatedDomains {
            domains: kept,
            truncated,
        } = truncate_fetched_domains(domains(count));
        assert_eq!(kept, domains(count - over));
        assert_eq!(truncated, over);
    }
}

#[test]
fn format_refresh_toast_includes_truncation_and_skipped_counts() {
    let max = MAX_WEBSITES;
    for (count, over, skipped, text) in [
        (1, 0, 0, "1 website".into()),
        (42, 0, 0, "42 websites".into()),
        (
            max,
            15,
            0,
            format!("{max} websites, 15 over limit of {max}"),
        ),
        (10, 0, 1, "10 websites, 1 line skipped".into()),
        (
            max,
            5,
            3,
            format!("{max} websites, 5 over limit of {max}, 3 lines skipped"),
        ),
    ] {
        let toast = format_refresh_toast("Ads", count, over, skipped);
        assert_eq!(toast, format!("Refreshed “Ads” ({text})"));
    }
}

fn with_lists(id: &str, lists: &[&str]) -> BlockStatus {
    let lists: Vec<String> = lists.iter().map(|s| s.to_string()).collect();
    make!(BlockStatus, id: id, config: make!(BlockConfig, lists: lists))
}

#[test]
fn delete_custom_list_confirmation_reflects_affected_block_count() {
    let blocks = [
        with_lists("b1", &["social", "custom-1"]),
        with_lists("b2", &["custom-2"]),
        with_lists("b3", &["custom-1", "custom-2"]),
    ];
    for (list, count) in [("custom-0", 0), ("custom-1", 2), ("custom-2", 2)] {
        assert_eq!(count_referencing_blocks(&blocks, list), count);
    }
    for (count, text) in [
        (0, "permanently deletes"),
        (1, "removes it from 1 block."),
        (3, "removes it from 3 blocks."),
    ] {
        let (heading, body) = delete_custom_list_confirmation("My List", count);
        assert_eq!(heading, "Delete “My List”?");
        assert!(body.contains(text));
        assert_eq!(body.contains("removes it from"), count > 0);
    }
}

#[test]
fn armed_cooldown_block_ids_for_list_filters_matching_update_cooldowns() {
    use ExitCooldownAction::{Stop, Update};
    let blocks = [
        ("b1", "custom:1", 120.0, Some(Update)),
        ("b2", "custom:1", 120.0, Some(Stop)),
        ("b3", "custom:1", 0.0, Some(Update)),
        ("b4", "custom:2", 120.0, Some(Update)),
        ("b5", "custom:1", 130.0, None),
    ];
    let blocks = blocks.map(|(id, list, until, action)| {
        make!(
            BlockStatus, ..with_lists(id, &[list]), exit_cooldown_until: until,
            exit_cooldown_action: action,
        )
    });
    assert_eq!(
        armed_cooldown_block_ids_for_list(&blocks, "custom:1"),
        ["b1", "b5"]
    );
}

#[test]
fn format_save_custom_list_toast_reports_skipped_lines_when_nonzero() {
    for (created, skipped, text) in [
        (false, 0, "Saved “News”"),
        (false, 1, "Saved “News” (1 line skipped)"),
        (false, 4, "Saved “News” (4 lines skipped)"),
        (true, 0, "Created “News”"),
        (true, 2, "Created “News” (2 lines skipped)"),
    ] {
        assert_eq!(
            format_save_custom_list_toast(created, "News", skipped),
            text
        );
    }
}

#[test]
fn custom_list_refresh_guard_tracks_per_list_transitions() {
    let guard = CustomListRefreshGuard::default();
    let refreshing = || ["a", "b"].map(|list| guard.is_refreshing(list));
    assert_eq!(refreshing(), [false, false]);
    assert!(guard.begin("a") && !guard.begin("a"));
    assert_eq!(refreshing(), [true, false]);
    assert!(guard.begin("b"));
    assert_eq!(refreshing(), [true, true]);
    assert!(guard.finish("a") && !guard.finish("a"));
    assert_eq!(refreshing(), [false, true]);
    assert!(guard.begin("a") && guard.finish("a") && guard.finish("b"));
    assert_eq!(refreshing(), [false, false]);
}

#[test]
fn non_interactive_unlock_explanation_covers_lock_kinds_and_contexts() {
    use LockKind::{Cooldown, Hardcore, None as NoLock, Password, Random, Restart, Strict};
    use UnlockScope::{Session, Settings};
    let (protect_until, start) = (1_800_003_600.0, Some(1_800_001_800.0));
    let (until, starts) = (format_time(protect_until), format_time(1_800_001_800.0));
    let active = |lock| {
        let mut b = make!(BlockStatus, ..block("b1", "Deep Focus", lock), active: true);
        b.config_mut().protect_until = protect_until;
        b
    };
    let protected = |lock| make!(BlockStatus, ..active(lock), active: false, protected: true);
    let committed = |lock, start: Option<f64>| {
        make!(
            BlockStatus, ..active(lock), active: false, commitment_locked: true,
            next_sched_start: start,
        )
    };
    let (committed_heading, restart) = ("Scheduled window committed", "Unlocks after a restart");
    let ends = "can't be unlocked. It ends on its own when the time is up.";
    let never = "blocks can't be skipped, paused, or weakened once committed.";
    for (block, scope, heading, body) in [
        (active(Strict), Session, "Strict lock", ends.into()),
        (active(Hardcore), Session, "Hardcore lock", ends.into()),
        (
            protected(Strict),
            Settings,
            "Strict lock",
            format!("is strict, so its settings stay protected until {until}."),
        ),
        (
            committed(Hardcore, start),
            Settings,
            committed_heading,
            format!("starts soon ({starts}) and is locked in. Hardcore {never}"),
        ),
        (
            committed(Hardcore, None),
            Settings,
            committed_heading,
            format!("starts soon and is locked in. Hardcore {never}"),
        ),
        (
            committed(Strict, None),
            Settings,
            committed_heading,
            format!("starts soon and is locked in. Strict {never}"),
        ),
        (
            active(Restart),
            Session,
            restart,
            "unlocks after you restart your computer. Blocking stays on until then.".into(),
        ),
        (
            protected(Restart),
            Settings,
            restart,
            format!("stays protected until you restart your computer (or until {until})."),
        ),
        (
            committed(Restart, start),
            Settings,
            restart,
            format!("starts soon ({starts}) and is committed until you restart your computer."),
        ),
        (
            committed(Restart, None),
            Settings,
            restart,
            "starts soon and is committed until you restart your computer.".into(),
        ),
        (
            make!(BlockStatus, ..active(NoLock), protected: true),
            Settings,
            "Settings are protected",
            format!("is protected until {until}."),
        ),
    ] {
        let given = non_interactive_unlock_explanation(&block, scope).unwrap();
        assert_eq!(given.0, heading);
        assert_eq!(given.1, format!("“Deep Focus” {body}"));
    }
    // The others have a dialog to unlock them, or no lock.
    for lock in [NoLock, Random, Password, Cooldown] {
        assert!(
            non_interactive_unlock_explanation(&active(lock), Session).is_none(),
            "{lock:?}"
        );
    }
}

#[test]
fn evaluate_challenge_input_handles_paste_prefix_mismatch_and_completion() {
    use ChallengeInputOutcome::{Evaluated, PasteRejected};
    let evaluate = |before, after| evaluate_challenge_input(before, after, "Ab3!z");
    assert!(matches!(evaluate("", "Ab"), PasteRejected { .. }));
    assert!(matches!(evaluate("A", "Ab3"), PasteRejected { .. }));
    for (before, after, correct, wrong) in [
        ("", "A", 1, None),
        ("Ab", "Abx", 2, Some(3)),
        ("Abx", "Ab", 2, None),
        ("Ab3!", "Ab3!z", 5, None),
        ("Ab3!z", "Ab3!z?", 5, Some(6)),
    ] {
        let mismatch = wrong.map(|n| format!("Character {n} doesn't match the challenge text."));
        let ready_to_submit = after == "Ab3!z";
        let expected = Evaluated {
            correct,
            total: 5,
            mismatch,
            ready_to_submit,
        };
        assert_eq!(evaluate(before, after), expected);
    }
}

#[test]
fn validate_custom_list_form_checks_name_url_and_website_limit() {
    use CustomListFormField::{Name, Url, Websites};
    let max = MAX_WEBSITES;
    let too_many = domains(max + 1).join("\n");
    let too_many_text = format!(
        "A custom list can hold at most {max} websites (currently {})",
        max + 1
    );
    for (name, url, sites, field, message) in [
        (
            "   ",
            "",
            "example.com",
            Name,
            "Enter a name for the custom list",
        ),
        (
            "News",
            "http://example.com/list.txt",
            "example.com",
            Url,
            "https://",
        ),
        ("Huge", "", &too_many, Websites, &too_many_text),
    ] {
        let error = validate_custom_list_form(None, name, url, sites, None).unwrap_err();
        assert_eq!(error.field, field);
        assert!(error.message.contains(message), "{}", error.message);
    }

    let (url, at) = ("https://example.com/hosts.txt", Some(1_800_000_000.0));
    let sites = "# comment\n0.0.0.0 ads.example.com\nnot a domain!!!\ntracker.example.org\n";
    let (id, padded) = (Some("custom-1"), format!("  {url}  "));
    let valid = validate_custom_list_form(id, "  Ads & Trackers  ", &padded, sites, at).unwrap();
    let expected = make!(
        CustomList, id: "custom-1", name: "Ads & Trackers", source_url: Some(url.into()),
        last_refreshed: at, websites: ["ads.example.com", "tracker.example.org"],
    );
    assert_eq!((valid.list, valid.skipped), (expected, 1));

    let created = validate_custom_list_form(None, "Manual", "   ", "example.com", None).unwrap();
    let expected = make!(CustomList, name: "Manual", websites: ["example.com"]);
    assert_eq!((created.list, created.skipped), (expected, 0));
}

#[test]
fn prepare_fetched_preview_truncates_and_formats_summary() {
    let one = format_fetch_preview_summary(1, 128, 0, 0);
    assert_eq!(one, "Fetched 1 website (128 bytes)");
    let skipped = format_fetch_preview_summary(12, 2048, 0, 3);
    assert_eq!(skipped, "Fetched 12 websites (2048 bytes), 3 lines skipped");

    let max = MAX_WEBSITES;
    let fetched = RemoteListFetch {
        domains: domains(max + 4),
        skipped: 2,
        bytes_read: 65_536,
    };
    let preview = prepare_fetched_preview(fetched);
    assert_eq!(preview.domains, domains(max));
    let rest = format!("4 over limit of {max}, 2 lines skipped");
    assert_eq!(
        preview.summary,
        format!("Fetched {max} websites (65536 bytes), {rest}")
    );
}

#[test]
fn toggle_selected_list_preserves_canonical_order_across_builtins_and_customs() {
    let (first, second) = (LISTS[0].id, LISTS[1].id);
    let custom = ["custom-a", "custom-b"].map(|id| make!(CustomList, id: id));
    let mut selected = vec![];
    for (list, on, expected) in [
        ("custom-b", true, &["custom-b"][..]),
        (second, true, &[second, "custom-b"]),
        ("custom-a", true, &[second, "custom-a", "custom-b"]),
        (first, true, &[first, second, "custom-a", "custom-b"]),
        ("custom-a", true, &[first, second, "custom-a", "custom-b"]),
        (first, false, &[second, "custom-a", "custom-b"]),
    ] {
        selected = toggle_selected_list(&selected, list, on, &custom);
        assert_eq!(selected, expected);
    }
    // Lists that are gone are left out.
    let stale = ["deleted-custom".to_string(), second.to_string()];
    assert_eq!(
        toggle_selected_list(&stale, "custom-a", true, &custom),
        [second, "custom-a"]
    );
}

#[test]
fn choose_lists_headings_expose_heading_role_and_level_two() {
    run_on_gtk_thread(|| {
        let (custom, builtin) = build_choose_lists_headings();
        for (heading, text) in [(&custom, "Custom lists"), (&builtin, "Built-in lists")] {
            assert_eq!(heading.label(), text);
            assert_eq!(heading.accessible_role(), AccessibleRole::Heading);
            assert_accessible_level(heading, 2);
            assert!(heading.has_css_class("heading"));
            assert_eq!(heading.xalign(), 0.0);
        }
        assert!(custom.hexpands());
        assert_eq!(builtin.margin_top(), 6);
    });
}

#[test]
fn custom_list_form_error_lifecycle_on_entries_and_text_view() {
    run_on_gtk_thread(|| {
        let (name, url) = (adw::EntryRow::new(), adw::EntryRow::new());
        let (_, view, _) = build_website_editor("");
        let feedback = CustomListFeedback::new(&name, &url, &view);
        let rows = [&feedback.name_error, &feedback.url_error].map(|e| e.list_row());
        let websites = feedback.websites_error.widget();
        let (fetch, save) = (feedback.fetch_status.widget(), feedback.save_error.widget());
        assert!(![&fetch, &websites].iter().any(|w| w.is_visible()));

        // An error is shown at the field until that changes.
        let check = |field: &gtk::Widget, shown: &gtk::Widget, expected: bool| {
            assert_eq!(shown.is_visible(), expected);
            assert_eq!(field.has_css_class("error"), expected);
            let invalid = gtk::test_accessible_has_state(field, AccessibleState::Invalid);
            assert_eq!(invalid, expected);
            assert_eq!(field.relates(AccessibleRelation::ErrorMessage), expected);
        };
        for (error, field, row) in [
            (&feedback.name_error, &name, &rows[0]),
            (&feedback.url_error, &url, &rows[1]),
        ] {
            check(field.upcast_ref(), row.upcast_ref(), false);
            error.set("Wrong");
            check(field.upcast_ref(), row.upcast_ref(), true);
            field.set_text("https://example.com/list.txt");
            check(field.upcast_ref(), row.upcast_ref(), false);
        }
        feedback.websites_error.set("Too many websites");
        check(view.upcast_ref(), websites.upcast_ref(), true);
        view.buffer().set_text("example.com");
        check(view.upcast_ref(), websites.upcast_ref(), false);

        feedback.fetch_status.set("Fetching remote list…");
        feedback.save_error.set("Daemon unreachable");
        assert!(fetch.is_visible() && save.is_visible());
        feedback.clear_all();
        assert!(!fetch.is_visible() && !save.is_visible());
    });
}

/// A window with these widgets below each other.
fn open_window(widgets: &[&gtk::Widget]) -> adw::Window {
    let content = dialog_box(12);
    widgets.iter().for_each(|w| content.append(*w));
    let window = adw::Window::builder()
        .default_width(520)
        .default_height(420)
        .build();
    window.set_content(Some(&content));
    window.present();
    pump_events();
    window
}

fn focus(widget: &impl IsA<gtk::Widget>) {
    assert!(widget.grab_focus());
    pump_events();
    assert!(has_focus_within(widget));
}

#[test]
fn custom_list_async_focus_guard_restores_focus_when_reenabled() {
    run_on_gtk_thread(|| {
        let (entry, fetch) = (adw::EntryRow::new(), gtk::Button::with_label("Fetch URL"));
        entry.add_suffix(&fetch);
        let group = adw::PreferencesGroup::new();
        group.add(&entry);
        let save = gtk::Button::with_label("Save List");
        let window = open_window(&widgets![group, save]);

        focus(&fetch);
        let guard = AsyncFocusGuard::capture(&fetch);
        fetch.set_sensitive(false);
        pump_events();
        fetch.set_sensitive(true);
        assert!(guard.restore());
        pump_events();
        assert!(has_focus_within(&fetch));

        // The focus isn't taken back from where it was moved meanwhile.
        focus(&save);
        let guard = AsyncFocusGuard::capture(&save);
        save.set_sensitive(false);
        focus(&entry);
        save.set_sensitive(true);
        assert!(!guard.restore());
        pump_events();
        assert!(has_focus_within(&entry));
        window.destroy();
        pump_events();
    });
}

#[test]
fn custom_list_rebuild_listbox_preserves_row_key_control_and_fallbacks() {
    run_on_gtk_thread(|| {
        let row = |id: &str, refreshing: bool| {
            let row = adw::ActionRow::builder()
                .title(id)
                .activatable(true)
                .build();
            util::set_row_key(&row, id);
            let button = |icon, label| util::icon_button_labeled(icon, label, label);
            for (control, name) in [
                (custom_list_refresh_button(id, refreshing), "refresh"),
                (button("document-edit-symbolic", "Edit list"), "edit"),
                (button("user-trash-symbolic", "Delete list"), "delete"),
            ] {
                set_control_name(&control, name);
                row.add_suffix(&control);
            }
            row
        };
        let new = gtk::Button::with_label("New custom list");
        let [custom, builtin] = [(); 2].map(|_| {
            gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .build()
        });
        builtin.append(&adw::ActionRow::builder().title("Social").build());
        let window = open_window(&widgets![new, custom, builtin]);
        let show = |rows: &[adw::ActionRow]| {
            rebuild_listbox(&custom, &widgets![new, builtin], |list| {
                rows.iter().for_each(|r| list.append(r));
            });
            pump_events();
        };
        let control = |id: &str, name: &str| custom.row(id).control::<gtk::Widget>(name);

        // The focus follows the row and stays on the same button.
        show(&[row("cl-1", false), row("cl-2", false)]);
        focus(&control("cl-2", "edit"));
        show(&[row("cl-2", false), row("cl-1", false)]);
        assert_eq!(RootExt::focus(&window).unwrap(), control("cl-2", "edit"));

        // A button that can't be used now leaves it to the row, and the last
        // row that goes to the button for new lists.
        show(&[row("cl-1", false)]);
        focus(&control("cl-1", "refresh"));
        show(&[row("cl-1", true)]);
        assert!(has_focus_within(&custom.row("cl-1")));
        show(&[row("cl-1", false)]);
        focus(&control("cl-1", "delete"));
        show(&[build_empty_custom_lists_row()]);
        assert!(has_focus_within(&new));
        window.destroy();
        pump_events();
    });
}

#[test]
fn dialog_shell_wraps_plain_content_once_and_preserves_existing_scroller() {
    run_on_gtk_thread(|| {
        let scroller = |dialog: &adw::Dialog| {
            let view = dialog.child().and_downcast::<adw::ToolbarView>().unwrap();
            view.content()
                .and_downcast::<gtk::ScrolledWindow>()
                .unwrap()
        };
        let dialog = dialog_shell("Plain", 420, &dialog_box(12));
        assert_eq!(
            scroller(&dialog).hscrollbar_policy(),
            gtk::PolicyType::Never
        );
        assert!(scroller(&dialog).propagates_natural_height());
        assert!(dialog.follows_content_size());

        // A footer sits below the scroller, so it's always in view.
        let button = gtk::Button::with_label("Start");
        let dialog = dialog_shell_with_footer("Footer", 420, &dialog_box(12), &widgets![button]);
        assert!(button.is_ancestor(&dialog.child().unwrap()));
        assert!(
            button
                .ancestor(gtk::ScrolledWindow::static_type())
                .is_none()
        );

        let existing = gtk::ScrolledWindow::builder()
            .child(&dialog_box(12))
            .build();
        assert_eq!(
            scroller(&dialog_shell("Scrolled", 480, &existing)),
            existing
        );
    });
}

#[test]
fn choose_app_pagination_preserves_focus_and_announces_loaded_count() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        let count = APP_CHOOSER_PAGE_SIZE + 5;
        let apps: Vec<_> = (0..count).map(|i| app(&format!("App {i:03}"))).collect();
        let check = |mode, more: &str, text: &str| {
            let toggle = |_: &AppEntry, _| Ok(vec![]);
            let dialog = choose_app_with_lists(&ctx, &apps, &[], mode, vec![], vec![], toggle);
            pump_events();
            let expander = dialog.find(|_: &adw::ExpanderRow| true);
            if let Some(expander) = &expander {
                expander.set_expanded(true);
                pump_events();
            }
            let more = dialog.row(more);
            wait_for(|| more.is_mapped());
            focus(&more);
            let announced = capture_announcements(|| {
                more.emit_by_name::<()>("activated", &[]);
                pump_events();
            });
            assert!(RootExt::focus(&ctx.window).is_some());
            // The rows of apps that can't be allowed can't have the focus.
            assert!(expander.is_none_or(|e| has_focus_within(&e)));
            let polite = |a: &crate::announce::RecordedAnnouncement| a.priority == Priority::Medium;
            assert!(
                announced
                    .iter()
                    .any(|a| polite(a) && a.message.contains(text)),
                "{announced:?}"
            );
            dialog.force_close();
        };
        check(AppMode::Block, "__more__", "Loaded 5 more apps");
        if cfg!(target_os = "linux") {
            check(
                AppMode::Allow,
                "__more_unavailable__",
                "Loaded 5 more unavailable apps",
            );
        }
    });
}

#[test]
fn explain_alert_dialog_restores_focus_on_dismiss() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let trigger = gtk::Button::with_label("Trigger Explain");
        ctx.window.set_content(Some(&trigger));
        ctx.open();
        focus(&trigger);
        super::explain(&ctx, "Heads up", "Details");
        pump_events();
        ctx.alert("Heads up").force_close();
        pump_events();
        assert!(has_focus_within(&trigger));
    });
}

#[test]
fn dialogs_grow_with_the_text_size() {
    run_on_gtk_thread(|| {
        let settings = gtk::Settings::default().unwrap();
        let before = settings.gtk_xft_dpi();
        for (scale, width) in [(1, 420), (2, 840)] {
            settings.set_gtk_xft_dpi(96 * 1024 * scale);
            assert_eq!(
                dialog_shell("Text", 420, &dialog_box(12)).content_width(),
                width
            );
        }
        settings.set_gtk_xft_dpi(before);
    });
}
