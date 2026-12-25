use super::quick_start::quick_start_requires_dialog;
use super::search::can_activate_focus_search;
use super::state::*;
use super::*;
use crate::announce::capture_announcements;
use crate::util::has_focus_within;
use crate::util::tests::{Find, assert_accessible_label, pump_events, run_on_gtk_thread};
use crate::widgets::ring::RingColor;
use deepwork_core::format_clock;
use deepwork_core::format_time;
use deepwork_core::model::{AppMode, BlockConfig, PomodoroDetail, PomodoroPhase, WebsiteMode};
use deepwork_core::protocol::{BrowserEnforcementState, BrowserEntry, BrowserPolicyStatus};
use deepwork_core::protocol::{Capabilities, ExtensionStatus, HardcoreStatus};
use std::collections::BTreeSet;

const NOW: f64 = 1_800_000_000.0;

fn named(name: &str) -> BlockStatus {
    make!(BlockStatus, id: name, config: make!(BlockConfig, name: name))
}

fn enforcing(id: &str, config: BlockConfig) -> BlockStatus {
    make!(BlockStatus, id: id, config: config, active: true, enforcing: true)
}

fn scheduled(name: &str, active: bool) -> BlockStatus {
    make!(
        BlockStatus, id: name, active: active, enforcing: active,
        config: make!(BlockConfig, name: name, schedule_enabled: true, schedule: [[9 * 60, 17 * 60]]),
    )
}

fn status(config_version: u64, blocks: impl Into<Vec<BlockStatus>>) -> Status {
    make!(Status, config_version: config_version, blocks: blocks.into())
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|&s| s.into()).collect()
}

/// The hero for `status`, whose blocks all run.
fn hero(memory: &mut HeroMemory, status: &Status) -> HeroState {
    memory.hero(status, &status.blocks.iter().collect::<Vec<_>>(), NOW, 0.0)
}

fn manual_break(until: f64) -> BlockStatus {
    make!(BlockStatus, id: "manual", active: true, on_break: true, paused: true, pause_until: until)
}

fn pomodoro_break(minutes: u32, left: f64) -> BlockStatus {
    let config = make!(BlockConfig, break_every: 25, break_length: minutes);
    make!(BlockStatus, id: "pomo", config: config, active: true, on_break: true, pomodoro: Some((true, left)))
}

#[track_caller]
fn assert_left(ring: &mut BreakRing, block: &BlockStatus, now: f64, end: f64, fraction: f64) {
    let (until, left) = ring.progress(&[block], now);
    assert!((until - end).abs() < 1e-6, "{until}");
    assert!((left - fraction).abs() < 1e-6, "{left}");
}

#[test]
fn break_ring_drains_over_the_whole_break() {
    for minutes in [5, 10, 15] {
        let total = f64::from(minutes) * 60.0;
        let mut ring = BreakRing::default();
        for fraction in [1.0, 0.5, 0.0] {
            let (left, now) = (total * fraction, NOW + total * (1.0 - fraction));
            assert_left(
                &mut ring,
                &pomodoro_break(minutes, left),
                now,
                NOW + total,
                fraction,
            );
        }
        // A manual break is as long as what was left at first.
        let block = manual_break(NOW + total);
        for fraction in [1.0, 0.25, 0.0] {
            let now = NOW + total * (1.0 - fraction);
            assert_left(&mut ring, &block, now, NOW + total, fraction);
        }
        let next = NOW + total + 60.0;
        assert_left(
            &mut ring,
            &manual_break(next + 600.0),
            next,
            next + 600.0,
            1.0,
        );
        ring.progress(&[], next);
        assert_left(
            &mut ring,
            &manual_break(next + 600.0),
            next + 300.0,
            next + 600.0,
            1.0,
        );
    }
}

#[test]
fn break_ring_uses_the_length_that_the_service_reports() {
    // A long break takes 15 minutes, not the 5 of a short one. A block without
    // breaks can still have them in one session.
    let mut ring = BreakRing::default();
    for (break_length, left, total) in [(5, 450.0, 900.0), (5, 75.0, 300.0), (0, 600.0, 900.0)] {
        let detail = PomodoroDetail {
            phase: PomodoroPhase::LongBreak,
            seconds_until_switch: left,
            break_total_seconds: total,
            cycle: 4,
            cycles_per_long_break: 4,
        };
        let b =
            make!(BlockStatus, ..pomodoro_break(break_length, left), pomodoro_detail: Some(detail));
        assert_left(&mut ring, &b, NOW, NOW + left, left / total);
    }
}

#[test]
fn counts_of_allowed_sites_and_apps_are_what_every_list_lets_through() {
    assert_eq!(count_allowed_sites(&set(&["example.com"]), &[]), None);
    // Blocked: github.com with its subdomains, but not notgithub.com. Only the
    // first list has docs.rs itself, and both have sub.docs.rs.
    let blocked = set(&["github.com", "blocked.org"]);
    let first = set(&[
        "github.com",
        "api.github.com",
        "notgithub.com",
        "docs.rs",
        "rust-lang.org",
    ]);
    let second = set(&[
        "sub.docs.rs",
        "rust-lang.org",
        "notgithub.com",
        "sub.blocked.org",
    ]);
    assert_eq!(count_allowed_sites(&blocked, &[first, second]), Some(3));

    let blocked = set(&["Slack", "Discord"]);
    assert_eq!(count_allowed_apps(&blocked, &[]), None);
    let first = ["Firefox", "Code", "SLACK", "Alacritty"].map(String::from);
    let second = ["firefox", "CODE", "slack", "Terminal"].map(String::from);
    assert_eq!(count_allowed_apps(&blocked, &[&first, &second]), Some(2));

    let allow = |sites: &[&str], apps: &[&str]| {
        let to_vec = |items: &[&str]| items.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();
        make!(
            BlockConfig, websites: to_vec(sites), website_mode: WebsiteMode::Allow,
            apps: to_vec(apps), app_mode: AppMode::Allow,
        )
    };
    let blocks = [
        allow(
            &["github.com", "docs.rs", "rust-lang.org"],
            &["Firefox", "Code", "Slack"],
        ),
        allow(&["sub.docs.rs", "rust-lang.org"], &["firefox", "slack"]),
        make!(BlockConfig, websites: ["rust-lang.org"], apps: ["SLACK"]),
    ]
    .map(|config| enforcing("b", config));
    let counts = compute_enforcing_counts(3, &blocks.iter().collect::<Vec<_>>());
    let expected = EnforcingCounts {
        sites: 1,
        allowed_sites: Some(1),
        apps: 1,
        allowed_apps: Some(1),
    };
    assert_eq!(counts, expected);
}

#[test]
fn counts_are_kept_until_the_version_or_the_blocks_change() {
    let counts = |sites, apps| EnforcingCounts {
        sites,
        apps,
        ..Default::default()
    };
    let mut cache = EnforcingCountsCache::default();
    let config = make!(BlockConfig, websites: ["a.com", "b.com"], apps: ["discord"]);
    let mut a = enforcing("a", config.clone());
    // For a single block, the service's own counts are used.
    (a.effective_website_count, a.effective_app_count) = (42, 7);
    assert_eq!(cache.get_or_compute(1, &[&a]), counts(42, 7));
    (a.effective_website_count, a.effective_app_count) = (99, 12);
    assert_eq!(cache.get_or_compute(1, &[&a]), counts(42, 7));
    assert_eq!(cache.get_or_compute(2, &[&a]), counts(99, 12));
    let b = enforcing(
        "b",
        make!(BlockConfig, websites: ["c.com"], apps: ["steam"]),
    );
    assert_eq!(cache.get_or_compute(2, &[&a, &b]), counts(3, 2));

    // Without versions, nothing is kept, and the service's counts may be missing.
    assert_eq!(cache.get_or_compute(0, &[&a]), counts(2, 1));
    a.config_mut().websites.push("c.com".into());
    assert_eq!(cache.get_or_compute(0, &[&a]), counts(3, 1));
}

#[test]
fn cooldown_phase_distinguishes_idle_pending_and_claimable() {
    let mut b = BlockStatus::default();
    assert_eq!(cooldown_phase(&b, NOW), 0);
    b.cooldown_unlock_at = NOW + 30.0;
    assert_eq!(cooldown_phase(&b, NOW), 1);
    // It can be claimed even before the service says until when.
    assert_eq!(cooldown_phase(&b, NOW + 30.0), 2);
    let window = deepwork_core::model::COOLDOWN_CLAIM_WINDOW;
    assert_eq!(cooldown_phase(&b, NOW + 30.0 + window), 0);
    b.cooldown_claim_until = NOW + 60.0;
    assert_eq!(cooldown_phase(&b, NOW), 2);
}

#[test]
fn rows_are_rebuilt_when_something_they_show_changes() {
    let mut sig = DashboardSig::default();
    let mut changed = |b: &BlockStatus, now| sig.changed(&status(1, [b.clone()]), now);
    let mut b = scheduled("work", true);
    (b.allowance_left, b.window_end) = (120.0, Some(NOW + 600.0));
    assert!(changed(&b, NOW));
    assert!(!changed(&b, NOW + 1.0));
    // A countdown isn't a change.
    (b.allowance_left, b.window_end) = (90.0, Some(NOW + 590.0));
    assert!(!changed(&b, NOW));

    // Undo grace and a cooldown also change the rows by running out.
    type Change = fn(&mut BlockStatus);
    let steps: [(Change, f64); 11] = [
        (|b| b.allowance_left = 59.0, 0.0),
        (|b| b.undo_grace_until = NOW + 10.0, 0.0),
        (|_| {}, 15.0),
        (|b| b.cooldown_unlock_at = NOW + 30.0, 15.0),
        (|b| b.cooldown_claim_until = NOW + 60.0, 15.0),
        (|b| b.session_locked = true, 15.0),
        (|b| b.paused = true, 15.0),
        (|b| b.break_cooldown_until = NOW + 100.0, 15.0),
        (|b| b.protected = true, 15.0),
        (|b| b.schedule_paused_until = NOW + 3600.0, 15.0),
        (|b| b.schedule_paused_until = 0.0, 15.0),
    ];
    for (i, (change, later)) in steps.into_iter().enumerate() {
        change(&mut b);
        assert!(changed(&b, NOW + later), "step {i}");
        assert!(!changed(&b, NOW + later + 1.0), "step {i}");
    }
}

#[test]
fn rows_are_rebuilt_for_new_versions_and_other_blocks() {
    let (work, play) = (named("work"), named("play"));
    let renamed = make!(BlockStatus, ..work.clone(), config: make!(BlockConfig, name: "Deep Work"));
    let mut sig = DashboardSig::default();
    // Without versions, the settings themselves count.
    for next in [
        status(1, []),
        status(1, [work.clone()]),
        status(2, [work.clone()]),
        status(2, [play.clone()]),
        status(2, [play.clone(), work.clone()]),
        status(2, [work.clone(), play.clone()]),
        status(0, [work.clone()]),
        status(0, [renamed]),
        status(1, [work]),
    ] {
        assert!(sig.changed(&next, NOW));
        assert!(!sig.changed(&next, NOW));
    }
}

#[test]
fn hero_for_a_frozen_computer_and_for_a_break() {
    let mut memory = HeroMemory::default();
    let block = manual_break(NOW + 600.0);
    memory.breaks.progress(&[&block], NOW);
    let frozen = make!(Status, frozen_until: NOW + 300.0, blocks: [block.clone()]);
    let until = format_time(NOW + 300.0);
    let state = hero(&mut memory, &frozen);
    assert_eq!(
        (state.title, state.caption, state.mode),
        ("Frozen", "FROZEN", RingMode::Frozen)
    );
    assert_eq!(
        state.subtitle,
        format!("Your computer stays locked until {until}.")
    );
    assert_eq!((state.fraction, state.value), (1.0, format_clock(300.0)));
    assert!(state.color == RingColor::Named("blue".into()));
    assert_eq!(state.state, format!("frozen:{until}"));
    assert_eq!(
        state.message,
        format!("Frozen until {until}. Your computer stays locked.")
    );
    // The ring starts anew after the freeze.
    assert_left(&mut memory.breaks, &block, NOW + 300.0, NOW + 600.0, 1.0);

    let state = hero(&mut memory, &status(1, [pomodoro_break(10, 300.0)]));
    assert_eq!(
        (state.title, state.caption, state.mode),
        ("On a break", "BREAK", RingMode::Break)
    );
    assert_eq!(
        state.subtitle,
        format!("Everything is unblocked until {until}. Enjoy it.")
    );
    assert_eq!((state.fraction, state.value), (0.5, format_clock(300.0)));
    assert!(state.color == RingColor::Named("green".into()));
    assert_eq!(state.state, "break");
    assert_eq!(
        state.message,
        format!("On a break. Everything is unblocked until {until}.")
    );
}

#[test]
fn hero_for_running_blocks() {
    let mut memory = HeroMemory::default();
    let window = |b: BlockStatus, start, end| make!(BlockStatus, ..b, window_start: Some(NOW + start), window_end: Some(NOW + end));
    let config =
        make!(BlockConfig, color: "red", websites: ["reddit.com", "x.com"], apps: ["discord"]);
    let mut short = window(enforcing("short", config), -300.0, 300.0);
    let config = make!(BlockConfig, color: "purple", websites: ["news.ycombinator.com"]);
    let long = window(enforcing("long", config), -600.0, 600.0);

    // The ring is the one of the block that ends last.
    let state = hero(&mut memory, &status(1, [short.clone(), long.clone()]));
    let until = format_time(NOW + 600.0);
    let what = "3 websites and 1 app";
    assert_eq!(
        (state.title, state.caption),
        ("Focus mode is on", "REMAINING")
    );
    assert_eq!((state.mode, state.fraction), (RingMode::Focus, 0.5));
    assert!(state.color == RingColor::Named("purple".into()));
    assert_eq!(state.value, format_clock(600.0));
    assert_eq!(state.subtitle, format!("Blocking {what} until {until}"));
    assert_eq!(state.state, format!("focus:{what}:{until}:unlocked"));
    assert_eq!(
        state.message,
        format!("Focus mode is on. Blocking {what} until {until}.")
    );

    short.session_locked = true;
    let state = hero(&mut memory, &status(1, [short, long]));
    assert_eq!(
        state.subtitle,
        format!("Blocking {what} until {until} · locked")
    );
    assert_eq!(state.state, format!("focus:{what}:{until}:locked"));
    assert_eq!(
        state.message,
        format!("Focus mode is on. Blocking {what} until {until}, locked.")
    );

    // Hardcore mode counts more than a lock.
    let allow = make!(
        BlockConfig, websites: ["docs.rs"], website_mode: WebsiteMode::Allow,
        apps: ["firefox", "code"], app_mode: AppMode::Allow,
    );
    let block = window(enforcing("allow", allow), 0.0, 1200.0);
    let mut hardcore = status(2, [make!(BlockStatus, ..block, session_locked: true)]);
    hardcore.hardcore = make!(HardcoreStatus, until: NOW + 1200.0);
    let state = hero(&mut memory, &hardcore);
    let (until, what) = (
        format_time(NOW + 1200.0),
        "all websites but 1 and all apps but 2",
    );
    assert_eq!(
        state.subtitle,
        format!("Blocking {what} until {until} · hardcore")
    );
    assert_eq!(state.state, format!("focus:{what}:{until}:hardcore"));
    assert_eq!(
        state.message,
        format!("Focus mode is on. Blocking {what} until {until}, hardcore.")
    );

    // A block that blocks nothing by itself.
    let mut empty = status(
        3,
        [window(
            enforcing("empty", BlockConfig::default()),
            0.0,
            1200.0,
        )],
    );
    let state = hero(&mut memory, &empty);
    assert_eq!(state.subtitle, format!("Focus mode is on until {until}"));
    assert_eq!(state.message, format!("Focus mode is on until {until}."));
    empty.blocks[0].session_locked = true;
    let state = hero(&mut memory, &empty);
    assert_eq!(
        state.subtitle,
        format!("Focus mode is on until {until} · locked")
    );
}

#[test]
fn hero_while_nothing_runs() {
    let mut memory = HeroMemory::default();
    let state = memory.hero(&status(1, []), &[], NOW, 0.0);
    assert_eq!(
        (state.title, state.mode),
        ("Welcome to DeepWork", RingMode::Idle)
    );
    assert!(
        state
            .subtitle
            .starts_with("Make a block of the sites and apps that pull you away")
    );
    assert_eq!((state.fraction, state.caption), (0.0, "FOCUSED TODAY"));
    assert!(state.color == RingColor::Accent);
    assert_eq!(state.message, "No blocks running.");

    let state = memory.hero(&status(1, [named("Work")]), &[], NOW, 5400.0);
    assert_eq!(
        (state.title, state.value.as_str()),
        ("Ready to focus?", "1h 30m")
    );
    assert_eq!(
        state.subtitle,
        "Pick a block and choose how long it should run."
    );
    assert_eq!(state.message, "Focus mode ended. Ready to focus.");
}

#[test]
fn quick_start_offers_the_last_block_or_the_first() {
    let durations = [
        (25, "25m"),
        (60, "1h"),
        (90, "1h 30m"),
        (24 * 60, "1d"),
        (26 * 60, "1d 2h"),
    ];
    for (minutes, text) in durations {
        assert_eq!(format_quick_start_duration(minutes), text);
    }
    let mut blocks = status(1, ["Social", "Deep Work"].map(named));
    for (last, minutes, id, label) in [
        (Some("Deep Work"), 45, "Deep Work", "Start Deep Work · 45m"),
        (Some("deleted"), 60, "Social", "Start Social · 1h"),
        (None, 90, "Social", "Start Social · 1h 30m"),
    ] {
        let target = QuickStartTarget {
            block_id: id.into(),
            minutes,
            label: label.into(),
        };
        assert_eq!(
            select_quick_start_target(&blocks, NOW, last, minutes),
            Some(target)
        );
    }
    assert_eq!(
        select_quick_start_target(&status(1, []), NOW, Some("Social"), 60),
        None
    );
    blocks.blocks[1].active = true;
    assert_eq!(
        select_quick_start_target(&blocks, NOW, Some("Social"), 60),
        None
    );
    blocks.blocks[1].active = false;
    blocks.frozen_until = NOW + 60.0;
    assert_eq!(
        select_quick_start_target(&blocks, NOW, Some("Social"), 60),
        None
    );

    // A block that is running or has a lock needs the dialog.
    for (active, lock, dialog) in [
        (false, LockKind::None, false),
        (true, LockKind::None, true),
        (false, LockKind::Strict, true),
    ] {
        let block = make!(BlockStatus, active: active, config: make!(BlockConfig, lock: lock));
        assert_eq!(quick_start_requires_dialog(&block), dialog);
    }
}

#[test]
fn search_finds_names_websites_apps_and_filter_lists() {
    let videos = make!(
        BlockConfig, name: "Video Sites", websites: ["youtube.com", "twitch.tv"],
        apps: ["Discord", "org.videolan.VLC"], lists: ["social", "news"],
    );
    for query in [
        "",
        "   ",
        "video",
        "SITES",
        "YOUTUBE",
        "twitch",
        "discord",
        "vlc",
        "Social Media",
        "news",
    ] {
        assert!(block_matches_search(&videos, query), "{query}");
    }
    for query in ["gambling", "reddit.com"] {
        assert!(!block_matches_search(&videos, query), "{query}");
    }
    let (videos, work) = (
        make!(BlockStatus, id: "videos", config: videos),
        named("Work"),
    );
    let found = |query| filter_blocks(&[&videos, &work], query);
    assert_eq!(found("  ").len(), 2);
    assert_eq!(found("vlc")[0].id, "videos");
    assert_eq!(found("vlc").len(), 1);
    assert!(found("steam").is_empty());

    assert!(can_activate_focus_search(true, "focus", Some("list"), true));
    assert!(!can_activate_focus_search(
        false,
        "focus",
        Some("list"),
        true
    ));
    assert!(!can_activate_focus_search(
        true,
        "settings",
        Some("list"),
        true
    ));
    assert!(!can_activate_focus_search(
        true,
        "focus",
        Some("editor"),
        true
    ));
    assert!(!can_activate_focus_search(true, "focus", None, true));
    assert!(!can_activate_focus_search(
        true,
        "focus",
        Some("list"),
        false
    ));
}

#[test]
fn unlock_labels_tell_the_state_of_the_cooldown() {
    for (state, label) in [
        (
            UnlockActionState::CooldownPending,
            "Unlock Social Media (cooldown pending)",
        ),
        (UnlockActionState::Ready, "Unlock Social Media"),
        (
            UnlockActionState::CooldownClaim,
            "Confirm unlock for Social Media",
        ),
    ] {
        assert_eq!(unlock_accessible_label(state, "Social Media"), label);
    }
}

#[test]
fn readiness_card_shows_warnings_until_it_is_dismissed_or_there_is_a_block() {
    let caps = |https_filter| make!(Capabilities, os: "Linux", browser_policies: true, https_filter: https_filter);
    let firefox = BrowserEntry {
        name: "Firefox".into(),
        state: BrowserEnforcementState::RestartRequired,
    };
    let policies =
        make!(BrowserPolicyStatus, browsers: vec![firefox], firefox_restart_required: true);
    let mut status = make!(Status, browser_policies: policies);
    status.settings.https_filter = false;
    assert!(!derive_readiness_card_state(true, &status, &caps(true)).visible);
    let card = derive_readiness_card_state(false, &status, &caps(true));
    assert!(card.visible && card.show_https_filter_hint);
    assert_eq!(card.browser_icon, "dialog-warning-symbolic");
    assert!(card.browser_summary.contains("Restart Firefox"));
    assert_eq!(card.browser_warnings.len(), 1);
    assert_eq!(card.browser_warnings[0].0, "Restart Firefox");

    status.browser_policies.firefox_restart_required = false;
    status.browser_policies.firefox_skipped_non_admin = true;
    let card = derive_readiness_card_state(false, &status, &caps(true));
    assert!(card.visible);
    assert_eq!(card.browser_icon, "dialog-warning-symbolic");
    assert!(card.browser_summary.contains("non-administrators"));
    assert_eq!(card.browser_warnings.len(), 1);
    assert_eq!(card.browser_warnings[0].0, "Firefox skipped");

    // The hint about the filter is only for systems that have it.
    assert!(!derive_readiness_card_state(false, &status, &caps(false)).show_https_filter_hint);
    status.settings.https_filter = true;
    assert!(!derive_readiness_card_state(false, &status, &caps(true)).show_https_filter_hint);

    for block in [named("Work"), enforcing("work", BlockConfig::default())] {
        let status = make!(Status, blocks: [block]);
        assert!(!derive_readiness_card_state(false, &status, &caps(true)).visible);
    }
}

#[test]
fn readiness_card_tells_about_the_browser_extension() {
    let caps = Capabilities::all("Linux");
    let card = derive_readiness_card_state(false, &Status::default(), &caps);
    assert!(card.visible);
    assert_eq!(card.extension_icon, "security-low-symbolic");
    assert!(card.extension_summary.contains("Not connected"));
    assert!(card.extension_summary.contains("block page"));

    let extension = make!(
        ExtensionStatus, connected: true, browsers: ["Firefox", "Chrome"], version: Some("0.3.0".into()),
    );
    let status = make!(Status, extension: extension);
    let card = derive_readiness_card_state(false, &status, &caps);
    assert!(card.visible);
    assert_eq!(card.extension_icon, "security-high-symbolic");
    assert!(
        card.extension_summary
            .contains("Connected (Firefox, Chrome) (v0.3.0)")
    );
    assert!(card.extension_summary.contains("your block page"));
}

#[test]
fn schedule_menu_depends_on_pause_and_commitment() {
    use ScheduleMenuAction::*;
    let menu = |b: &BlockStatus| derive_schedule_controls(b, NOW);
    for active in [false, true] {
        let block = scheduled("Deep Work", active);
        let mut without = block.clone();
        without.config_mut().schedule_enabled = false;
        assert!(menu(&without).is_none());
        without = block.clone();
        without.config_mut().schedule.clear();
        assert!(menu(&without).is_none());

        let state = menu(&block).unwrap();
        assert_eq!(state.paused_pill, None);
        assert_eq!(
            (state.label.as_str(), state.tooltip),
            ("Schedule for Deep Work", "Schedule actions")
        );
        assert_eq!(state.items, [SkipNext, PauseSchedule]);

        let paused = make!(BlockStatus, ..block, schedule_paused_until: NOW + 7200.0);
        let state = menu(&paused).unwrap();
        assert!(state.paused_pill.unwrap().starts_with("Paused until "));
        assert_eq!(state.label, "Schedule for Deep Work");
        assert_eq!(state.items, [ChangePause, ResumeSchedule]);
    }
    let labels =
        [SkipNext, PauseSchedule, ChangePause, ResumeSchedule].map(ScheduleMenuAction::label);
    assert_eq!(
        labels,
        ["Skip next", "Pause schedule", "Change…", "Resume schedule"]
    );

    let mut committed = make!(BlockStatus, ..scheduled("Work", false), commitment_locked: true);
    for (lock, tooltip) in [
        (
            LockKind::Random,
            "Committed — unlock required to pause or skip",
        ),
        (
            LockKind::Strict,
            "Committed — starts soon and can't be paused or skipped",
        ),
    ] {
        committed.config_mut().lock = lock;
        assert_eq!(menu(&committed).unwrap().tooltip, tooltip);
    }
}

#[test]
fn schedule_menu_button_runs_the_action_that_was_picked() {
    run_on_gtk_thread(|| {
        let mut block = scheduled("Deep Work", true);
        for paused_until in [0.0, NOW + 7200.0] {
            block.schedule_paused_until = paused_until;
            let state = derive_schedule_controls(&block, NOW).unwrap();
            let picked = Rc::new(RefCell::new(Vec::new()));
            let pick = with!([picked], move |action| picked.borrow_mut().push(action));
            let button = build_schedule_menu_button(&state, pick);
            assert_eq!(button.label().as_deref(), Some("Schedule"));
            assert!(button.has_css_class("flat"));
            assert_eq!(button.widget_name(), "dw-ctrl:schedule-menu");
            assert_accessible_label(&button, "Schedule for Deep Work");

            let menu = button.menu_model().unwrap();
            assert_eq!(menu.n_items(), 2);
            for (i, action) in (0..).zip(state.items) {
                let text = |name| {
                    menu.item_attribute_value(i, name, None)
                        .unwrap()
                        .get::<String>()
                };
                assert_eq!(text("label").as_deref(), Some(action.label()));
                button
                    .activate_action(&text("action").unwrap(), None)
                    .unwrap();
            }
            assert_eq!(*picked.borrow(), state.items);
        }
    });
}

/// The menu in the second of two rows keeps keyboard focus while the rows are
/// rebuilt, also when it's open.
fn assert_menu_keeps_focus(name: &str, build: impl Fn(&str) -> gtk::MenuButton) {
    let list = boxed_list("Blocks");
    let fallback = gtk::Button::with_label("Fallback");
    let content = vbox(8).build();
    append!(content; fallback, list);
    let window = adw::Window::builder().content(&content).build();
    window.present();
    let rebuild = || {
        rebuild_listbox(&list, &widgets![fallback], |list| {
            for id in ["work", "social"] {
                let row = WrappingActionRow::new(id, Some("Scheduled"), true);
                set_row_key(&row.row, id);
                row.add_action(&build(id));
                list.append(&row.row);
            }
        });
        pump_events();
        list.row_at_index(1)
            .unwrap()
            .get(|_: &gtk::MenuButton| true)
    };
    let menu = rebuild();
    assert!(menu.grab_focus());
    let menu = rebuild();
    assert!(menu.widget_name() == name && has_focus_within(&menu));
    menu.popup();
    pump_events();
    assert!(has_focus_within(&rebuild()));
    window.close();
    pump_events();
}

#[test]
fn menus_in_rows_keep_keyboard_focus_when_the_rows_are_rebuilt() {
    run_on_gtk_thread(|| {
        assert_menu_keeps_focus("dw-ctrl:schedule-menu", |id| {
            let state = derive_schedule_controls(&scheduled(id, false), NOW).unwrap();
            build_schedule_menu_button(&state, |_| {})
        });
        assert_menu_keeps_focus("dw-ctrl:queued-sessions", |id| {
            let sessions = [[NOW, NOW + 1800.0], [NOW + 7200.0, NOW + 9000.0]];
            let block = make!(BlockStatus, ..named(id), active: true, upcoming_sessions: sessions);
            queued_sessions_button(&block, |_, _| {}).unwrap()
        });
    });
}

#[test]
fn a_search_without_matches_is_announced_once() {
    run_on_gtk_thread(|| {
        let search = SearchController::new();
        assert_eq!(search.empty.accessible_role(), gtk::AccessibleRole::Status);
        let window = adw::Window::builder().content(&search.empty).build();
        window.present();
        pump_events();
        // Typing on or clearing the search says nothing.
        for (query, announced) in [
            ("nonexistent", true),
            ("nonexistent2", false),
            ("", false),
            ("other", true),
        ] {
            let said = capture_announcements(|| {
                search.entry.set_text(query);
                search.sync_empty_state(true, 0, &[]);
            });
            assert_eq!(search.empty.is_visible(), !query.is_empty());
            assert_eq!(said.len(), usize::from(announced), "{query}");
            for said in said {
                let text = format!(
                    "No blocks match “{query}”. Try another name, website, app, or filter list."
                );
                assert_eq!((said.message, said.priority), (text, Medium));
                assert_eq!(said.widget, search.empty.clone().upcast::<gtk::Widget>());
            }
        }
        for (has_blocks, matches) in [(false, 0), (true, 1)] {
            search.sync_empty_state(has_blocks, matches, &[]);
            assert!(!search.empty.is_visible());
        }
        window.close();
        pump_events();
    });
}

#[test]
fn queued_sessions_can_be_cancelled_unless_the_block_is_locked() {
    run_on_gtk_thread(|| {
        let (second, third) = (NOW + 7200.0, NOW + 86_400.0);
        let sessions = [
            [NOW, NOW + 1800.0],
            [second, second + 5400.0],
            [third, third + 60.0],
        ];
        let block = |count: usize, lock, settings, committed| {
            make!(
                BlockStatus, ..named("Work"), config: make!(BlockConfig, name: "Work", lock: lock),
                active: true, settings_locked: settings, commitment_locked: committed,
                upcoming_sessions: sessions[..count].to_vec(),
            )
        };
        let cancelled = Rc::new(RefCell::new(vec![]));
        let menu = |block: &_| {
            let cancel = with!([cancelled], move |start, _: &_| cancelled
                .borrow_mut()
                .push(start));
            let button = queued_sessions_button(block, cancel)?;
            let content = button.popover().unwrap().child().unwrap();
            Some((button, content))
        };
        assert!(menu(&block(0, LockKind::None, false, false)).is_none());
        let start = |at| format!("Starts {}", format_time(at));
        for (count, lock, settings, committed, tooltip, heading, notice, action) in [
            (
                1,
                LockKind::None,
                false,
                false,
                "1 scheduled session — click to view or cancel",
                "Scheduled session",
                "",
                "Cancel",
            ),
            (
                3,
                LockKind::None,
                false,
                false,
                "3 scheduled sessions — click to view or cancel",
                "Scheduled sessions (3)",
                "",
                "Cancel",
            ),
            (
                2,
                LockKind::Password,
                true,
                false,
                "2 scheduled sessions — unlock required to cancel",
                "Scheduled sessions (2)",
                "unlock required",
                "Unlock and cancel",
            ),
            (
                2,
                LockKind::Strict,
                true,
                false,
                "2 scheduled sessions — Strict lock is active",
                "Scheduled sessions (2)",
                "Strict lock is active",
                "",
            ),
        ] {
            let (button, content) = menu(&block(count, lock, settings, committed)).unwrap();
            assert!(
                button.tooltip_text().unwrap().starts_with(tooltip),
                "{:?}",
                button.tooltip_text()
            );
            assert!(button.says(&start(NOW)) && content.says(heading));
            assert_eq!(button.says(&format!("+{}", count - 1)), count > 1);
            let text = tooltip.split(" — ").next().unwrap();
            let next = if count > 1 { "next " } else { "" };
            let name = format!("{text} for Work, {next}starting at {}", format_time(NOW));
            assert_accessible_label(&button, &name);
            assert!(content.has(|l: &gtk::Label| l.label().contains(notice)));
            assert!(content.only::<gtk::ScrolledWindow>().max_content_height() > 0);
            for (at, duration) in [(NOW, "30m"), (second, "1h 30m"), (third, "1m")]
                .iter()
                .take(count)
            {
                assert!(content.says(&format_time(*at)) && content.says(duration));
            }
            let buttons = content.all::<gtk::Button>();
            if action.is_empty() {
                assert!(buttons.is_empty());
                continue;
            }
            assert_eq!(buttons.len(), count);
            let label = format!(
                "{action} scheduled session starting at {} for Work",
                format_time(NOW)
            );
            assert_accessible_label(&buttons[0], &label);
            buttons[count - 1].emit_clicked();
            assert_eq!(cancelled.take(), [sessions[count - 1][0]]);
        }
    });
}
