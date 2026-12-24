use std::collections::BTreeSet;

use deepwork_core::model::{AppMode, BlockConfig, WebsiteMode};
use deepwork_core::protocol::{BlockStatus, HardcoreStatus, Status};
use deepwork_core::{format_clock, format_time};

use crate::widgets::ring::{RingColor, RingMode};

use super::state::{
    DashboardSig, EnforcingCounts, EnforcingCountsCache, HeroAnnouncement, HeroClasses,
    QuickStartTarget, compute_enforcing_counts, cooldown_phase, count_allowed_apps,
    count_allowed_sites, derive_hero_state, format_quick_start_duration, select_quick_start_target,
};
use super::{BreakRingTracker, format_focus_subtitle};

fn pomodoro_break_block(break_length_min: u32, remaining_secs: f64) -> BlockStatus {
    BlockStatus {
        id: "pomo".into(),
        config: BlockConfig {
            break_every: 25,
            break_length: break_length_min,
            ..Default::default()
        },
        active: true,
        enforcing: false,
        on_break: true,
        pomodoro: Some((true, remaining_secs)),
        ..Default::default()
    }
}

fn manual_break_block(pause_until: f64) -> BlockStatus {
    BlockStatus {
        id: "manual".into(),
        config: BlockConfig::default(),
        active: true,
        enforcing: false,
        on_break: true,
        paused: true,
        pause_until,
        ..Default::default()
    }
}

fn enforcing_block(id: &str, config: BlockConfig) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config,
        active: true,
        enforcing: true,
        ..Default::default()
    }
}

fn status_with(config_version: u64, blocks: Vec<BlockStatus>) -> Status {
    Status {
        config_version,
        blocks,
        ..Default::default()
    }
}

#[test]
fn pomodoro_break_ring_drains_proportionally_for_5_10_and_15_min() {
    for mins in [5u32, 10, 15] {
        let total = mins as f64 * 60.0;
        let mut tracker = BreakRingTracker::default();
        let now = 1_800_000_000.0;

        let b_full = pomodoro_break_block(mins, total);
        let (back, frac) = tracker.progress(&[&b_full], now);
        assert!((back - (now + total)).abs() < 1e-6);
        assert!((frac - 1.0).abs() < 1e-6);

        let b_half = pomodoro_break_block(mins, total / 2.0);
        let (_, frac_half) = tracker.progress(&[&b_half], now + total / 2.0);
        assert!((frac_half - 0.5).abs() < 1e-6);

        let b_done = pomodoro_break_block(mins, 0.0);
        let (_, frac_done) = tracker.progress(&[&b_done], now + total);
        assert!((frac_done - 0.0).abs() < 1e-6);
    }
}

#[test]
fn pomodoro_break_ring_uses_pomodoro_detail_for_short_long_and_override_breaks() {
    use deepwork_core::model::{PomodoroDetail, PomodoroPhase};

    let now = 1_800_000_000.0;

    // Block with 5m short break and 15m long break: long break drains over 15m (900s), not 5m.
    let mut tracker = BreakRingTracker::default();
    let long_half = BlockStatus {
        id: "pomo".into(),
        config: BlockConfig {
            break_every: 25,
            break_length: 5,
            long_break_length: 15,
            long_break_every: 4,
            ..Default::default()
        },
        active: true,
        on_break: true,
        pomodoro: Some((true, 450.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::LongBreak,
            seconds_until_switch: 450.0,
            break_total_seconds: 900.0,
            cycle: 4,
            cycles_per_long_break: 4,
        }),
        ..Default::default()
    };
    let (back, frac) = tracker.progress(&[&long_half], now);
    assert!((back - (now + 450.0)).abs() < 1e-6);
    assert!((frac - 0.5).abs() < 1e-6);

    // Short break on the same block drains over 5m (300s).
    let short_quarter = BlockStatus {
        pomodoro: Some((true, 75.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::ShortBreak,
            seconds_until_switch: 75.0,
            break_total_seconds: 300.0,
            cycle: 1,
            cycles_per_long_break: 4,
        }),
        ..long_half.clone()
    };
    let (_, frac_short) = tracker.progress(&[&short_quarter], now + 1000.0);
    assert!((frac_short - 0.25).abs() < 1e-6);

    // Ad-hoc StartBlock override (config.break_length == 0) still uses break_total_seconds.
    let adhoc = BlockStatus {
        id: "adhoc".into(),
        config: BlockConfig::default(),
        active: true,
        on_break: true,
        pomodoro: Some((true, 600.0)),
        pomodoro_detail: Some(PomodoroDetail {
            phase: PomodoroPhase::LongBreak,
            seconds_until_switch: 600.0,
            break_total_seconds: 900.0,
            cycle: 4,
            cycles_per_long_break: 4,
        }),
        ..Default::default()
    };
    let (_, frac_adhoc) = tracker.progress(&[&adhoc], now + 2000.0);
    assert!((frac_adhoc - (600.0 / 900.0)).abs() < 1e-6);
}

#[test]
fn manual_break_ring_tracks_initial_observed_duration_and_resets() {
    for mins in [5u32, 10, 15] {
        let total = mins as f64 * 60.0;
        let mut tracker = BreakRingTracker::default();
        let start = 1_800_000_000.0;
        let until = start + total;
        let b = manual_break_block(until);

        let (back, frac0) = tracker.progress(&[&b], start);
        assert!((back - until).abs() < 1e-6);
        assert!((frac0 - 1.0).abs() < 1e-6);

        let (_, frac_quarter) = tracker.progress(&[&b], start + total * 0.75);
        assert!((frac_quarter - 0.25).abs() < 1e-6);

        let (_, frac_end) = tracker.progress(&[&b], until);
        assert!((frac_end - 0.0).abs() < 1e-6);

        tracker.reset();
        // Starting a new 10m break after reset starts full again.
        let next_start = until + 60.0;
        let next_b = manual_break_block(next_start + 600.0);
        let (_, frac_next) = tracker.progress(&[&next_b], next_start);
        assert!((frac_next - 1.0).abs() < 1e-6);
    }
}

#[test]
fn focus_subtitle_omits_empty_what_text_without_double_spaces() {
    assert_eq!(
        format_focus_subtitle("", "14:30", ""),
        "Focus mode is on until 14:30"
    );
    assert_eq!(
        format_focus_subtitle("", "14:30", " · locked"),
        "Focus mode is on until 14:30 · locked"
    );
    assert_eq!(
        format_focus_subtitle("3 websites and 1 app", "14:30", " · hardcore"),
        "Blocking 3 websites and 1 app until 14:30 · hardcore"
    );
}

#[test]
fn count_allowed_sites_intersects_allowlists_and_excludes_denied_domains() {
    let set = |items: &[&str]| -> BTreeSet<String> { items.iter().map(|s| (*s).into()).collect() };

    assert_eq!(count_allowed_sites(&set(&["example.com"]), &[]), None);

    let denied = set(&["github.com", "blocked.org"]);
    let allow1 = set(&[
        "github.com",
        "api.github.com",
        "notgithub.com",
        "docs.rs",
        "rust-lang.org",
    ]);
    let allow2 = set(&[
        "sub.docs.rs",
        "rust-lang.org",
        "notgithub.com",
        "sub.blocked.org",
    ]);

    // Candidates across allow1 and allow2:
    // - github.com, api.github.com, sub.blocked.org: denied by `denied`
    // - docs.rs: allowed by allow1, not by allow2
    // - sub.docs.rs: allowed by allow1 (via docs.rs) and allow2 -> counted
    // - rust-lang.org: allowed by both -> counted
    // - notgithub.com: not denied by github.com, allowed by both -> counted
    assert_eq!(count_allowed_sites(&denied, &[allow1, allow2]), Some(3));
}

#[test]
fn count_allowed_apps_intersects_case_insensitively_and_excludes_blocked_apps() {
    let blocked: BTreeSet<String> = ["Slack", "Discord"].iter().map(|s| (*s).into()).collect();
    assert_eq!(count_allowed_apps(&blocked, &[]), None);

    let allow1: Vec<String> = ["Firefox", "Code", "SLACK", "Alacritty"]
        .iter()
        .map(|s| (*s).into())
        .collect();
    let allow2: Vec<String> = ["firefox", "CODE", "slack", "Terminal"]
        .iter()
        .map(|s| (*s).into())
        .collect();

    // Intersection of allow1 & allow2 (case-insensitive): firefox, code, slack.
    // Subtract blocked ("Slack"): leaves firefox, code -> 2.
    assert_eq!(
        count_allowed_apps(&blocked, &[&allow1[..], &allow2[..]]),
        Some(2)
    );
}

#[test]
fn compute_enforcing_counts_combines_multi_block_allowlists_and_blocklists() {
    let b1 = enforcing_block(
        "b1",
        BlockConfig {
            websites: vec![
                "github.com".into(),
                "docs.rs".into(),
                "rust-lang.org".into(),
            ],
            website_mode: WebsiteMode::Allow,
            apps: vec!["Firefox".into(), "Code".into(), "Slack".into()],
            app_mode: AppMode::Allow,
            ..Default::default()
        },
    );
    let b2 = enforcing_block(
        "b2",
        BlockConfig {
            websites: vec!["sub.docs.rs".into(), "rust-lang.org".into()],
            website_mode: WebsiteMode::Allow,
            apps: vec!["firefox".into(), "slack".into()],
            app_mode: AppMode::Allow,
            ..Default::default()
        },
    );
    let b3 = enforcing_block(
        "b3",
        BlockConfig {
            websites: vec!["rust-lang.org".into()],
            website_mode: WebsiteMode::Block,
            apps: vec!["SLACK".into()],
            app_mode: AppMode::Block,
            ..Default::default()
        },
    );

    let counts = compute_enforcing_counts(3, &[&b1, &b2, &b3]);
    assert_eq!(
        counts,
        EnforcingCounts {
            site_count: 1,
            allowed_site_count: Some(1), // only sub.docs.rs survives
            app_count: 1,
            allowed_count: Some(1), // only firefox survives
        }
    );
}

#[test]
fn enforcing_counts_cache_hits_on_matching_version_and_invalidates_on_changes() {
    let mut cache = EnforcingCountsCache::default();
    let mut single = enforcing_block(
        "a",
        BlockConfig {
            websites: vec!["example.com".into()],
            ..Default::default()
        },
    );
    // Single-block fast path trusts effective_*_count when config_version != 0.
    single.effective_website_count = 42;
    single.effective_app_count = 7;

    let first = cache.get_or_compute(1, &[&single]);
    assert_eq!(
        first,
        EnforcingCounts {
            site_count: 42,
            allowed_site_count: None,
            app_count: 7,
            allowed_count: None,
        }
    );

    // Mutate counts without bumping config_version or changing IDs -> cache hit.
    single.effective_website_count = 99;
    single.effective_app_count = 12;
    let cached = cache.get_or_compute(1, &[&single]);
    assert_eq!(cached, first);

    // Bumping config_version invalidates the cache.
    let refreshed = cache.get_or_compute(2, &[&single]);
    assert_eq!(refreshed.site_count, 99);
    assert_eq!(refreshed.app_count, 12);

    // Changing enforcing block IDs invalidates the cache even with same version.
    let second = enforcing_block(
        "b",
        BlockConfig {
            websites: vec!["news.ycombinator.com".into()],
            apps: vec!["steam".into()],
            ..Default::default()
        },
    );
    let combined = cache.get_or_compute(2, &[&single, &second]);
    assert_eq!(combined.site_count, 2);
    assert_eq!(combined.app_count, 1);
}

#[test]
fn enforcing_counts_cache_bypasses_cache_and_fast_path_when_config_version_is_zero() {
    let mut cache = EnforcingCountsCache::default();
    let mut single = enforcing_block(
        "legacy",
        BlockConfig {
            websites: vec!["a.com".into(), "b.com".into()],
            apps: vec!["discord".into()],
            ..Default::default()
        },
    );
    // Deliberately bogus effective_*_count to verify fast path is bypassed when version == 0.
    single.effective_website_count = 999;
    single.effective_app_count = 888;

    let c1 = cache.get_or_compute(0, &[&single]);
    assert_eq!(c1.site_count, 2);
    assert_eq!(c1.app_count, 1);

    // Adding a website with config_version == 0 must recompute (no stale cache hit).
    single.config.websites.push("c.com".into());
    let c2 = cache.get_or_compute(0, &[&single]);
    assert_eq!(c2.site_count, 3);
    assert_eq!(c2.app_count, 1);
}

#[test]
fn cooldown_phase_distinguishes_idle_pending_and_claimable() {
    let now = 1_000.0;
    let mut b = BlockStatus::default();
    assert_eq!(cooldown_phase(&b, now), 0);

    b.cooldown_unlock_at = now + 30.0;
    assert_eq!(cooldown_phase(&b, now), 1);

    // Crossing unlock_at before the daemon poll updates cooldown_claim_until -> claimable (2).
    assert_eq!(cooldown_phase(&b, now + 30.0), 2);
    assert_eq!(
        cooldown_phase(&b, now + 30.0 + deepwork_core::model::COOLDOWN_CLAIM_WINDOW),
        0
    );

    b.cooldown_claim_until = now + 60.0;
    assert_eq!(cooldown_phase(&b, now), 2);
}

#[test]
fn dashboard_sig_detects_structural_and_time_threshold_changes() {
    let now = 2_000.0;
    let mut sig = DashboardSig::default();
    let mut b = enforcing_block("work", BlockConfig::default());
    b.allowance_left = 120.0;
    b.window_end = Some(now + 600.0);

    // Initial poll always rebuilds, identical poll does not.
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now));
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now));

    // Non-structural countdown tick (window_end / allowance still >= 60s) does not rebuild.
    b.window_end = Some(now + 590.0);
    b.allowance_left = 90.0;
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now));

    // Crossing allowance_left < 60.0 triggers rebuild.
    b.allowance_left = 59.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now));
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now));

    // Entering undo grace triggers rebuild, expiring undo grace triggers rebuild.
    b.undo_grace_until = now + 10.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now));
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));

    // Cooldown phase transition triggers rebuild.
    b.cooldown_unlock_at = now + 30.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));
    b.cooldown_claim_until = now + 60.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));

    // Lock, pause, break cooldown, and protected flags trigger rebuilds.
    b.session_locked = true;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));
    b.paused = true;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));
    b.break_cooldown_until = now + 100.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));
    b.protected = true;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 15.0));
}

#[test]
fn derive_hero_state_frozen_sets_ring_copy_and_resets_break_tracker() {
    let now = 1_800_000_000.0;
    let frozen_until = now + 300.0;
    let mut break_tracker = BreakRingTracker::default();
    let mut counts_cache = EnforcingCountsCache::default();

    // Seed break_tracker to verify frozen resets it.
    let paused = manual_break_block(now + 600.0);
    break_tracker.progress(&[&paused], now);

    let status = Status {
        frozen_until,
        blocks: vec![paused.clone()],
        ..Default::default()
    };
    let hero = derive_hero_state(
        &status,
        &[&paused],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    let until = format_time(frozen_until);

    assert_eq!(
        hero.classes,
        HeroClasses {
            frozen: true,
            active: false,
        }
    );
    assert_eq!(hero.title, "Frozen");
    assert_eq!(
        hero.subtitle,
        format!("Your computer stays locked until {until}.")
    );
    assert!((hero.ring.fraction - 1.0).abs() < 1e-6);
    assert!(hero.ring.color == RingColor::Named("blue".into()));
    assert_eq!(hero.ring.value, format_clock(300.0));
    assert_eq!(hero.ring.caption, "FROZEN");
    assert_eq!(hero.ring.mode, RingMode::Frozen);
    assert_eq!(
        hero.announcement,
        HeroAnnouncement::Frozen {
            freeze_state: format!("frozen:{until}"),
            freeze_message: format!("Frozen until {until}. Your computer stays locked."),
        }
    );

    // After frozen reset, starting a shorter manual break starts at 1.0.
    let next_break = manual_break_block(now + 600.0);
    let (_, frac) = break_tracker.progress(&[&next_break], now + 300.0);
    assert!((frac - 1.0).abs() < 1e-6);
}

#[test]
fn derive_hero_state_break_tracks_progress_and_emits_break_announcement() {
    let now = 1_800_000_000.0;
    let b = pomodoro_break_block(10, 300.0);
    let status = status_with(1, vec![b.clone()]);
    let mut break_tracker = BreakRingTracker::default();
    let mut counts_cache = EnforcingCountsCache::default();

    let hero = derive_hero_state(
        &status,
        &[&b],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    let until = format_time(now + 300.0);

    assert_eq!(
        hero.classes,
        HeroClasses {
            frozen: false,
            active: true,
        }
    );
    assert_eq!(hero.title, "On a break");
    assert_eq!(
        hero.subtitle,
        format!("Everything is unblocked until {until}. Enjoy it.")
    );
    assert!((hero.ring.fraction - 0.5).abs() < 1e-6);
    assert!(hero.ring.color == RingColor::Named("green".into()));
    assert_eq!(hero.ring.value, format_clock(300.0));
    assert_eq!(hero.ring.caption, "BREAK");
    assert_eq!(hero.ring.mode, RingMode::Break);
    assert_eq!(
        hero.announcement,
        HeroAnnouncement::Active {
            hero_state: "break".into(),
            hero_message: format!("On a break. Everything is unblocked until {until}."),
        }
    );
}

#[test]
fn derive_hero_state_focus_handles_unlocked_locked_hardcore_and_allowlists() {
    let now = 1_800_000_000.0;
    let mut break_tracker = BreakRingTracker::default();
    let mut counts_cache = EnforcingCountsCache::default();

    let mut short = enforcing_block(
        "short",
        BlockConfig {
            color: "red".into(),
            websites: vec!["reddit.com".into(), "x.com".into()],
            apps: vec!["discord".into()],
            ..Default::default()
        },
    );
    short.window_start = Some(now - 300.0);
    short.window_end = Some(now + 300.0);
    short.effective_website_count = 2;
    short.effective_app_count = 1;

    let mut primary = enforcing_block(
        "primary",
        BlockConfig {
            color: "purple".into(),
            websites: vec!["news.ycombinator.com".into()],
            ..Default::default()
        },
    );
    primary.window_start = Some(now - 600.0);
    primary.window_end = Some(now + 600.0);

    // Unlocked multi-block focus: picks `primary` (longest window_end).
    let status = status_with(1, vec![short.clone(), primary.clone()]);
    let hero = derive_hero_state(
        &status,
        &[&short, &primary],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    let until = format_time(now + 600.0);

    assert_eq!(
        hero.classes,
        HeroClasses {
            frozen: false,
            active: true,
        }
    );
    assert_eq!(hero.title, "Focus mode is on");
    assert_eq!(
        hero.subtitle,
        format!("Blocking 3 websites and 1 app until {until}")
    );
    assert!((hero.ring.fraction - 0.5).abs() < 1e-6);
    assert!(hero.ring.color == RingColor::Named("purple".into()));
    assert_eq!(hero.ring.value, format_clock(600.0));
    assert_eq!(hero.ring.caption, "REMAINING");
    assert_eq!(hero.ring.mode, RingMode::Focus);
    assert_eq!(
        hero.announcement,
        HeroAnnouncement::Active {
            hero_state: format!("focus:3 websites and 1 app:{until}:unlocked"),
            hero_message: format!("Focus mode is on. Blocking 3 websites and 1 app until {until}."),
        }
    );

    // Locked focus (session_locked on any active block).
    short.session_locked = true;
    let locked_status = status_with(1, vec![short.clone(), primary.clone()]);
    let locked_hero = derive_hero_state(
        &locked_status,
        &[&short, &primary],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    assert_eq!(
        locked_hero.subtitle,
        format!("Blocking 3 websites and 1 app until {until} · locked")
    );
    assert_eq!(
        locked_hero.announcement,
        HeroAnnouncement::Active {
            hero_state: format!("focus:3 websites and 1 app:{until}:locked"),
            hero_message: format!(
                "Focus mode is on. Blocking 3 websites and 1 app until {until}, locked."
            ),
        }
    );

    // Hardcore takes precedence over locked and handles allowlist wording.
    let mut allow_only = enforcing_block(
        "allow",
        BlockConfig {
            color: "orange".into(),
            websites: vec!["docs.rs".into()],
            website_mode: WebsiteMode::Allow,
            apps: vec!["firefox".into(), "code".into()],
            app_mode: AppMode::Allow,
            ..Default::default()
        },
    );
    allow_only.window_start = Some(now);
    allow_only.window_end = Some(now + 1200.0);
    allow_only.session_locked = true;

    let hardcore_status = Status {
        config_version: 2,
        hardcore: HardcoreStatus {
            until: now + 1200.0,
            ..Default::default()
        },
        blocks: vec![allow_only.clone()],
        ..Default::default()
    };
    let hardcore_hero = derive_hero_state(
        &hardcore_status,
        &[&allow_only],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    let hc_until = format_time(now + 1200.0);
    assert_eq!(
        hardcore_hero.subtitle,
        format!("Blocking all websites but 1 and all apps but 2 until {hc_until} · hardcore")
    );
    assert_eq!(
        hardcore_hero.announcement,
        HeroAnnouncement::Active {
            hero_state: format!("focus:all websites but 1 and all apps but 2:{hc_until}:hardcore"),
            hero_message: format!(
                "Focus mode is on. Blocking all websites but 1 and all apps but 2 until {hc_until}, hardcore."
            ),
        }
    );
}

#[test]
fn derive_hero_state_idle_distinguishes_empty_and_populated_blocks() {
    let now = 1_800_000_000.0;
    let mut break_tracker = BreakRingTracker::default();
    let mut counts_cache = EnforcingCountsCache::default();

    let empty_status = status_with(1, vec![]);
    let empty_hero = derive_hero_state(
        &empty_status,
        &[],
        now,
        0.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    assert_eq!(
        empty_hero.classes,
        HeroClasses {
            frozen: false,
            active: false,
        }
    );
    assert_eq!(empty_hero.title, "Welcome to DeepWork");
    assert_eq!(
        empty_hero.subtitle,
        "Make a block of the sites and apps that pull you away, then switch it on when you need to concentrate."
    );
    assert!((empty_hero.ring.fraction - 0.0).abs() < 1e-6);
    assert!(empty_hero.ring.color == RingColor::Accent);
    assert_eq!(empty_hero.ring.caption, "FOCUSED TODAY");
    assert_eq!(empty_hero.ring.mode, RingMode::Idle);
    assert_eq!(
        empty_hero.announcement,
        HeroAnnouncement::Idle {
            hero_message: "No blocks running.",
        }
    );

    let idle_block = BlockStatus {
        id: "idle".into(),
        active: false,
        ..Default::default()
    };
    let ready_status = status_with(1, vec![idle_block]);
    let ready_hero = derive_hero_state(
        &ready_status,
        &[],
        now,
        5400.0,
        &mut break_tracker,
        &mut counts_cache,
    );
    assert_eq!(ready_hero.title, "Ready to focus?");
    assert_eq!(
        ready_hero.subtitle,
        "Pick a block and choose how long it should run."
    );
    assert_eq!(ready_hero.ring.value, "1h 30m");
    assert_eq!(
        ready_hero.announcement,
        HeroAnnouncement::Idle {
            hero_message: "Focus mode ended. Ready to focus.",
        }
    );
}

#[test]
fn format_quick_start_duration_formats_minutes_hours_and_days() {
    assert_eq!(format_quick_start_duration(25), "25m");
    assert_eq!(format_quick_start_duration(60), "1h");
    assert_eq!(format_quick_start_duration(90), "1h 30m");
    assert_eq!(format_quick_start_duration(24 * 60), "1d");
    assert_eq!(format_quick_start_duration(26 * 60), "1d 2h");
}

#[test]
fn select_quick_start_target_prefers_last_block_and_falls_back_to_first_idle() {
    let first = BlockStatus {
        id: "first".into(),
        config: BlockConfig {
            name: "Social".into(),
            ..Default::default()
        },
        active: false,
        ..Default::default()
    };
    let second = BlockStatus {
        id: "second".into(),
        config: BlockConfig {
            name: "Deep Work".into(),
            ..Default::default()
        },
        active: false,
        ..Default::default()
    };
    let running = BlockStatus {
        id: "running".into(),
        config: BlockConfig {
            name: "Meetings".into(),
            ..Default::default()
        },
        active: true,
        ..Default::default()
    };

    // Prefers saved last_block_id when present in idle blocks.
    assert_eq!(
        select_quick_start_target(false, &[], &[&first, &second], Some("second"), 45),
        Some(QuickStartTarget {
            block_id: "second".into(),
            duration_minutes: 45,
            label: "Start Deep Work · 45m".into(),
        })
    );

    // Falls back to first idle block when last_block_id refers to a deleted block.
    assert_eq!(
        select_quick_start_target(false, &[], &[&first, &second], Some("deleted"), 60),
        Some(QuickStartTarget {
            block_id: "first".into(),
            duration_minutes: 60,
            label: "Start Social · 1h".into(),
        })
    );

    // Falls back to first idle block when no last_block_id is saved.
    assert_eq!(
        select_quick_start_target(false, &[], &[&first, &second], None, 90),
        Some(QuickStartTarget {
            block_id: "first".into(),
            duration_minutes: 90,
            label: "Start Social · 1h 30m".into(),
        })
    );

    // Hidden when empty, when any block is running, or when frozen.
    assert_eq!(
        select_quick_start_target(false, &[], &[], Some("first"), 60),
        None
    );
    assert_eq!(
        select_quick_start_target(false, &[&running], &[&first], Some("first"), 60),
        None
    );
    assert_eq!(
        select_quick_start_target(true, &[], &[&first], Some("first"), 60),
        None
    );
}

#[test]
fn block_matches_search_matches_name_websites_apps_and_filter_lists() {
    use super::state::block_matches_search;

    let cfg = BlockConfig {
        name: "Video Sites".into(),
        websites: vec!["youtube.com".into(), "twitch.tv".into()],
        apps: vec!["Discord".into(), "org.videolan.VLC".into()],
        lists: vec!["social".into(), "news".into()],
        ..Default::default()
    };

    // Empty / whitespace query matches everything.
    assert!(block_matches_search(&cfg, ""));
    assert!(block_matches_search(&cfg, "   "));

    // Matches block name (case-insensitive substring).
    assert!(block_matches_search(&cfg, "video"));
    assert!(block_matches_search(&cfg, "SITES"));

    // Matches websites.
    assert!(block_matches_search(&cfg, "YOUTUBE"));
    assert!(block_matches_search(&cfg, "twitch"));

    // Matches apps.
    assert!(block_matches_search(&cfg, "discord"));
    assert!(block_matches_search(&cfg, "vlc"));

    // Matches included filter list title ("Social media", "News").
    assert!(block_matches_search(&cfg, "Social Media"));
    assert!(block_matches_search(&cfg, "news"));

    // Non-matching query returns false.
    assert!(!block_matches_search(&cfg, "gambling"));
    assert!(!block_matches_search(&cfg, "reddit.com"));
}

#[test]
fn unlock_accessible_label_announces_cooldown_pending_state() {
    use crate::block_actions::UnlockActionState;

    assert_eq!(
        super::unlock_accessible_label(UnlockActionState::CooldownPending, "Social Media"),
        "Unlock Social Media (cooldown pending)"
    );
    assert_eq!(
        super::unlock_accessible_label(UnlockActionState::Ready, "Social Media"),
        "Unlock Social Media"
    );
    assert_eq!(
        super::unlock_accessible_label(UnlockActionState::CooldownClaim, "Social Media"),
        "Confirm unlock for Social Media"
    );
}

#[test]
fn filter_blocks_and_empty_state_helpers_handle_blank_matching_and_miss_queries() {
    use super::search::{filter_blocks, search_empty_description, should_show_search_empty};

    let social = BlockStatus {
        id: "social".into(),
        active: true,
        config: BlockConfig {
            name: "Social".into(),
            websites: vec!["reddit.com".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let gaming = BlockStatus {
        id: "gaming".into(),
        active: false,
        config: BlockConfig {
            name: "Gaming".into(),
            apps: vec!["Steam".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let active = [&social];
    let idle = [&gaming];

    // Blank/whitespace query keeps all blocks and never shows the empty state.
    let all_active = filter_blocks(&active, "   ");
    let all_idle = filter_blocks(&idle, "   ");
    assert_eq!(all_active.len(), 1);
    assert_eq!(all_idle.len(), 1);
    assert!(!should_show_search_empty(
        true,
        "   ",
        all_active.len() + all_idle.len()
    ));

    // Matching query against a running block hides the empty state even when no idle blocks match.
    let matched_active = filter_blocks(&active, "reddit");
    let matched_idle = filter_blocks(&idle, "reddit");
    assert_eq!(matched_active.len(), 1);
    assert_eq!(matched_active[0].id, "social");
    assert!(matched_idle.is_empty());
    assert!(!should_show_search_empty(
        true,
        "reddit",
        matched_active.len() + matched_idle.len()
    ));

    // Matching query against an idle block hides the empty state.
    let matched_idle = filter_blocks(&idle, "steam");
    assert_eq!(matched_idle.len(), 1);
    assert_eq!(matched_idle[0].id, "gaming");
    assert!(!should_show_search_empty(true, "steam", matched_idle.len()));

    // Non-matching query with blocks shows the empty state with formatted description.
    let none_active = filter_blocks(&active, "news");
    let none_idle = filter_blocks(&idle, "news");
    assert!(none_active.is_empty());
    assert!(none_idle.is_empty());
    assert!(should_show_search_empty(true, "news", 0));
    assert!(!should_show_search_empty(false, "news", 0));
    assert_eq!(
        search_empty_description("news"),
        "No blocks match “news”. Try another name, website, app, or filter list."
    );
}

#[test]
fn can_activate_focus_search_requires_online_focus_list_page_and_visible_button() {
    use super::search::can_activate_focus_search;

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
fn quick_start_requires_dialog_for_active_or_locked_blocks_only() {
    use deepwork_core::model::LockKind;

    use super::quick_start::quick_start_requires_dialog;

    let mut block = BlockStatus::default();
    block.config.lock = LockKind::None;
    assert!(!quick_start_requires_dialog(&block));

    block.active = true;
    assert!(quick_start_requires_dialog(&block));

    block.active = false;
    block.config.lock = LockKind::Strict;
    assert!(quick_start_requires_dialog(&block));
}

#[test]
fn derive_readiness_card_state_respects_dismissed_flag_and_browser_warnings() {
    use deepwork_core::model::Settings;
    use deepwork_core::protocol::{
        BrowserEnforcementState, BrowserEntry, BrowserPolicyStatus, Capabilities,
    };

    use super::state::derive_readiness_card_state;

    let caps = Capabilities {
        os: "Linux".into(),
        browser_policies: true,
        https_filter: true,
        ..Default::default()
    };

    // Dismissed card stays hidden even when warnings or hints exist.
    let mut restart_status = Status {
        settings: Settings {
            https_filter: false,
            ..Default::default()
        },
        browser_policies: BrowserPolicyStatus {
            browsers: vec![BrowserEntry {
                name: "Firefox".into(),
                state: BrowserEnforcementState::RestartRequired,
            }],
            firefox_restart_required: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let dismissed = derive_readiness_card_state(true, &restart_status, &caps);
    assert!(!dismissed.visible);

    // Active card surfaces Firefox restart warning and Linux HTTPS filter hint.
    let restart_card = derive_readiness_card_state(false, &restart_status, &caps);
    assert!(restart_card.visible);
    assert_eq!(restart_card.browser_icon, "dialog-warning-symbolic");
    assert!(restart_card.browser_summary.contains("Restart Firefox"));
    assert_eq!(restart_card.browser_warnings.len(), 1);
    assert_eq!(restart_card.browser_warnings[0].0, "Restart Firefox");
    assert!(restart_card.show_https_filter_hint);

    // Non-admin Firefox folder warning is surfaced clearly.
    restart_status.browser_policies.firefox_restart_required = false;
    restart_status.browser_policies.firefox_skipped_non_admin = true;
    let non_admin = derive_readiness_card_state(false, &restart_status, &caps);
    assert!(non_admin.visible);
    assert_eq!(non_admin.browser_icon, "dialog-warning-symbolic");
    assert!(non_admin.browser_summary.contains("non-administrators"));
    assert_eq!(non_admin.browser_warnings.len(), 1);
    assert_eq!(non_admin.browser_warnings[0].0, "Firefox skipped");
}

#[test]
fn derive_readiness_card_state_gates_https_filter_hint_by_capability_and_setting() {
    use deepwork_core::model::Settings;
    use deepwork_core::protocol::Capabilities;

    use super::state::derive_readiness_card_state;

    let linux_caps = Capabilities {
        os: "Linux".into(),
        browser_policies: true,
        https_filter: true,
        ..Default::default()
    };
    let windows_caps = Capabilities {
        os: "Windows".into(),
        browser_policies: true,
        https_filter: false,
        ..Default::default()
    };

    let https_off = Status {
        settings: Settings {
            https_filter: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let https_on = Status {
        settings: Settings {
            https_filter: true,
            ..Default::default()
        },
        ..Default::default()
    };

    assert!(derive_readiness_card_state(false, &https_off, &linux_caps).show_https_filter_hint);
    assert!(!derive_readiness_card_state(false, &https_on, &linux_caps).show_https_filter_hint);
    assert!(!derive_readiness_card_state(false, &https_off, &windows_caps).show_https_filter_hint);
}

#[test]
fn derive_readiness_card_state_auto_hides_with_blocks_or_active_session() {
    use deepwork_core::protocol::Capabilities;

    use super::state::derive_readiness_card_state;

    let caps = Capabilities {
        os: "Linux".into(),
        browser_policies: true,
        https_filter: true,
        ..Default::default()
    };

    // First run: no blocks and not dismissed -> visible.
    let first_run = Status::default();
    assert!(derive_readiness_card_state(false, &first_run, &caps).visible);

    // Returning user with an idle block -> hidden automatically.
    let with_idle_block = Status {
        blocks: vec![BlockStatus {
            id: "focus".into(),
            active: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(!derive_readiness_card_state(false, &with_idle_block, &caps).visible);

    // Returning user with an active session -> hidden automatically.
    let with_active_block = Status {
        blocks: vec![BlockStatus {
            id: "focus".into(),
            active: true,
            enforcing: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(!derive_readiness_card_state(false, &with_active_block, &caps).visible);
}

#[test]
fn derive_readiness_card_state_maps_companion_extension_status() {
    use deepwork_core::protocol::{Capabilities, ExtensionStatus};

    use super::state::derive_readiness_card_state;

    let caps = Capabilities {
        os: "Linux".into(),
        browser_policies: true,
        https_filter: true,
        ..Default::default()
    };

    // Disconnected extension shows install guidance for HTTPS block pages and redirects.
    let disconnected = derive_readiness_card_state(false, &Status::default(), &caps);
    assert!(disconnected.visible);
    assert_eq!(disconnected.extension_icon, "security-low-symbolic");
    assert!(disconnected.extension_summary.contains("Not connected"));
    assert!(disconnected.extension_summary.contains("HTTPS"));

    // Connected extension reports browsers, version, and active HTTPS/HTTP block pages.
    let connected_status = Status {
        extension: ExtensionStatus {
            connected: true,
            browsers: vec!["Firefox".into(), "Chrome".into()],
            version: Some("0.3.0".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let connected = derive_readiness_card_state(false, &connected_status, &caps);
    assert!(connected.visible);
    assert_eq!(connected.extension_icon, "security-high-symbolic");
    assert!(
        connected
            .extension_summary
            .contains("Connected (Firefox, Chrome) (v0.3.0)")
    );
    assert!(connected.extension_summary.contains("HTTPS and HTTP"));
}

fn scheduled_block(id: &str, name: &str, active: bool) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            schedule_enabled: true,
            schedule: vec![[9 * 60, 17 * 60]],
            ..Default::default()
        },
        active,
        enforcing: active,
        ..Default::default()
    }
}

#[test]
fn derive_schedule_controls_hides_unscheduled_blocks() {
    use super::state::derive_schedule_controls;

    let now = 1_800_000_000.0;

    // Schedule disabled with slots -> None (both idle and active).
    let mut disabled = scheduled_block("work", "Work", false);
    disabled.config.schedule_enabled = false;
    assert_eq!(derive_schedule_controls(&disabled, now), None);
    disabled.active = true;
    assert_eq!(derive_schedule_controls(&disabled, now), None);

    // Schedule enabled with no slots -> None (both idle and active).
    let mut empty = scheduled_block("work", "Work", false);
    empty.config.schedule.clear();
    assert_eq!(derive_schedule_controls(&empty, now), None);
    empty.active = true;
    assert_eq!(derive_schedule_controls(&empty, now), None);
}

#[test]
fn derive_schedule_controls_exposes_skip_and_pause_when_unpaused() {
    use deepwork_core::model::LockKind;

    use super::state::{ScheduleMenuAction, derive_schedule_controls};

    let now = 1_800_000_000.0;
    for active in [false, true] {
        let b = scheduled_block("work", "Deep Work", active);
        let state = derive_schedule_controls(&b, now).expect("scheduled block should show menu");
        assert_eq!(state.paused_pill, None);
        assert_eq!(state.button_label, "Schedule");
        assert_eq!(state.accessible_label, "Schedule for Deep Work");
        assert_eq!(state.tooltip, "Schedule actions");
        assert_eq!(state.items[0].action, ScheduleMenuAction::SkipNext);
        assert_eq!(state.items[0].label, "Skip next");
        assert_eq!(state.items[1].action, ScheduleMenuAction::PauseSchedule);
        assert_eq!(state.items[1].label, "Pause schedule");
    }

    // Commitment-locked non-strict block explains unlock requirement.
    let mut committed = scheduled_block("work", "Deep Work", false);
    committed.commitment_locked = true;
    committed.config.lock = LockKind::Random;
    let state = derive_schedule_controls(&committed, now).expect("committed block");
    assert_eq!(
        state.tooltip,
        "Committed — unlock required to pause or skip"
    );

    // Commitment-locked strict block explains it cannot be paused or skipped.
    committed.config.lock = LockKind::Strict;
    let strict_state = derive_schedule_controls(&committed, now).expect("strict committed block");
    assert_eq!(
        strict_state.tooltip,
        "Committed — starts soon and can't be paused or skipped"
    );
}

#[test]
fn derive_schedule_controls_exposes_paused_pill_change_and_resume_when_paused() {
    use super::state::{ScheduleMenuAction, derive_schedule_controls};

    let now = 1_800_000_000.0;
    for active in [false, true] {
        let mut b = scheduled_block("work", "Deep Work", active);
        b.schedule_paused_until = now + 7200.0;
        let state = derive_schedule_controls(&b, now).expect("paused scheduled block");
        let pill = state.paused_pill.expect("paused status pill");
        assert!(pill.starts_with("Paused until "));
        assert_eq!(state.button_label, "Schedule");
        assert_eq!(state.accessible_label, "Schedule for Deep Work");
        assert_eq!(state.items[0].action, ScheduleMenuAction::ChangePause);
        assert_eq!(state.items[0].label, "Change…");
        assert_eq!(state.items[1].action, ScheduleMenuAction::ResumeSchedule);
        assert_eq!(state.items[1].label, "Resume schedule");
    }
}

#[test]
fn dashboard_sig_ignores_countdown_ticks_and_rebuilds_on_schedule_pause_changes() {
    let now = 1_800_000_000.0;
    let mut sig = DashboardSig::default();
    let mut b = scheduled_block("work", "Deep Work", true);
    b.window_end = Some(now + 1800.0);

    assert!(sig.changed(&status_with(1, vec![b.clone()]), now));
    // Live countdown tick advances `now` without changing structural state -> no rebuild.
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now + 1.0));
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now + 5.0));

    // Pausing the schedule changes `schedule_paused_until_sec` -> rebuilds row.
    b.schedule_paused_until = now + 3600.0;
    assert!(sig.changed(&status_with(1, vec![b.clone()]), now + 6.0));
    assert!(!sig.changed(&status_with(1, vec![b.clone()]), now + 7.0));

    // Resuming the schedule clears `schedule_paused_until_sec` -> rebuilds row.
    b.schedule_paused_until = 0.0;
    assert!(sig.changed(&status_with(1, vec![b]), now + 8.0));
}

#[test]
fn schedule_menu_button_exposes_labeled_actions_and_dispatches_callbacks() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use adw::prelude::*;

    use crate::util::tests::{assert_accessible_label, run_on_gtk_thread};

    use super::build_schedule_menu_button;
    use super::state::{ScheduleMenuAction, derive_schedule_controls};

    run_on_gtk_thread(|| {
        let now = 1_800_000_000.0;

        // Unpaused scheduled block -> Skip next & Pause schedule.
        let unpaused = scheduled_block("work", "Deep Work", true);
        let unpaused_state = derive_schedule_controls(&unpaused, now).unwrap();
        let fired = Rc::new(RefCell::new(Vec::<ScheduleMenuAction>::new()));
        let fired_cb = fired.clone();
        let btn = build_schedule_menu_button(&unpaused_state, move |a| {
            fired_cb.borrow_mut().push(a);
        });

        assert_eq!(btn.label().as_deref(), Some("Schedule"));
        assert!(btn.has_css_class("flat"));
        assert_eq!(btn.widget_name().as_str(), "dw-ctrl:schedule-menu");
        assert_accessible_label(&btn, "Schedule for Deep Work");

        let model = btn.menu_model().expect("schedule menu model");
        assert_eq!(model.n_items(), 2);
        assert_eq!(
            model
                .item_attribute_value(0, "label", None)
                .and_then(|v| v.str().map(str::to_string)),
            Some("Skip next".to_string())
        );
        assert_eq!(
            model
                .item_attribute_value(1, "label", None)
                .and_then(|v| v.str().map(str::to_string)),
            Some("Pause schedule".to_string())
        );

        assert!(btn.activate_action("schedule.skip-next", None).is_ok());
        assert!(btn.activate_action("schedule.pause-schedule", None).is_ok());
        assert_eq!(
            *fired.borrow(),
            vec![
                ScheduleMenuAction::SkipNext,
                ScheduleMenuAction::PauseSchedule
            ]
        );

        // Paused scheduled block -> Change… & Resume schedule.
        let mut paused = scheduled_block("work", "Deep Work", false);
        paused.schedule_paused_until = now + 7200.0;
        let paused_state = derive_schedule_controls(&paused, now).unwrap();
        let paused_fired = Rc::new(RefCell::new(Vec::<ScheduleMenuAction>::new()));
        let paused_fired_cb = paused_fired.clone();
        let paused_btn = build_schedule_menu_button(&paused_state, move |a| {
            paused_fired_cb.borrow_mut().push(a);
        });

        let paused_model = paused_btn.menu_model().expect("paused schedule menu model");
        assert_eq!(paused_model.n_items(), 2);
        assert_eq!(
            paused_model
                .item_attribute_value(0, "label", None)
                .and_then(|v| v.str().map(str::to_string)),
            Some("Change…".to_string())
        );
        assert_eq!(
            paused_model
                .item_attribute_value(1, "label", None)
                .and_then(|v| v.str().map(str::to_string)),
            Some("Resume schedule".to_string())
        );

        assert!(
            paused_btn
                .activate_action("schedule.change-pause", None)
                .is_ok()
        );
        assert!(
            paused_btn
                .activate_action("schedule.resume-schedule", None)
                .is_ok()
        );
        assert_eq!(
            *paused_fired.borrow(),
            vec![
                ScheduleMenuAction::ChangePause,
                ScheduleMenuAction::ResumeSchedule
            ]
        );
    });
}

#[test]
fn schedule_menu_focus_survives_rebuild_listbox_when_closed_and_open_gtk() {
    use adw::prelude::*;

    use crate::util::tests::{pump_events, run_on_gtk_thread};
    use crate::util::{WrappingActionRow, dot, rebuild_listbox, set_row_key};

    use super::build_schedule_menu_button;
    use super::state::derive_schedule_controls;

    if !crate::util::tests::has_display() {
        return;
    }

    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let now = 1_800_000_000.0;
        let make_row = |id: &str, name: &str| -> (gtk::ListBoxRow, gtk::MenuButton) {
            let block = scheduled_block(id, name, false);
            let state = derive_schedule_controls(&block, now).unwrap();
            let wrap = WrappingActionRow::new(name, Some("Scheduled"), true);
            set_row_key(&wrap.row, id);
            wrap.add_prefix(&dot("blue"));
            let menu_btn = build_schedule_menu_button(&state, |_| {});
            wrap.add_action(&menu_btn);
            (wrap.row, menu_btn)
        };

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        let fallback_btn = gtk::Button::with_label("Fallback");
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root_box.append(&fallback_btn);
        root_box.append(&list);

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(400)
            .content(&root_box)
            .build();
        win.present();
        pump_events();

        let (r1, _m1) = make_row("work", "Work");
        let (r2, m2) = make_row("social", "Social");
        list.append(&r1);
        list.append(&r2);
        pump_events();

        // 1. Focus on closed schedule menu button survives rebuild_listbox.
        assert!(m2.grab_focus());
        pump_events();

        rebuild_listbox(&list, &[fallback_btn.upcast_ref()], |l| {
            let (ra, _) = make_row("work", "Work");
            let (rb, _) = make_row("social", "Social");
            l.append(&ra);
            l.append(&rb);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after closed rebuild");
        let is_in_schedule_menu = focused.widget_name().as_str() == "dw-ctrl:schedule-menu"
            || focused
                .parent()
                .is_some_and(|p| p.widget_name().as_str() == "dw-ctrl:schedule-menu");
        assert!(
            is_in_schedule_menu,
            "focus should restore to schedule-menu button when popover was closed"
        );

        // 2. Focus inside an open schedule menu popover also restores cleanly across rebuild_listbox.
        let rebuilt_row = list.row_at_index(1).expect("social row");
        fn find_menu_button(w: &gtk::Widget) -> Option<gtk::MenuButton> {
            if let Ok(btn) = w.clone().downcast::<gtk::MenuButton>() {
                return Some(btn);
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Some(found) = find_menu_button(&ch) {
                    return Some(found);
                }
                c = ch.next_sibling();
            }
            None
        }
        let open_menu = find_menu_button(rebuilt_row.upcast_ref()).expect("schedule MenuButton");
        open_menu.popup();
        pump_events();

        rebuild_listbox(&list, &[fallback_btn.upcast_ref()], |l| {
            let (ra, _) = make_row("work", "Work");
            let (rb, _) = make_row("social", "Social");
            l.append(&ra);
            l.append(&rb);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after open rebuild");
        let is_in_schedule_menu = focused.widget_name().as_str() == "dw-ctrl:schedule-menu"
            || focused
                .parent()
                .is_some_and(|p| p.widget_name().as_str() == "dw-ctrl:schedule-menu");
        assert!(
            is_in_schedule_menu,
            "focus should restore to schedule-menu button when popover was open"
        );

        win.close();
        pump_events();
    });
}

#[test]
fn search_empty_exposes_status_role_and_announces_once_per_transition() {
    use adw::prelude::*;

    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        let search = super::search::SearchController::new();
        assert_eq!(
            search.search_empty.accessible_role(),
            gtk::AccessibleRole::Status
        );

        let win = adw::Window::builder()
            .default_width(480)
            .default_height(320)
            .content(&search.search_empty)
            .build();
        win.present();
        crate::util::tests::pump_events();

        // Transitioning into empty state records one polite announcement on search_empty.
        let first = crate::announce::capture_announcements(|| {
            search.sync_empty_state(true, "nonexistent", &[]);
        });
        assert!(search.search_empty.is_visible());
        assert_eq!(first.len(), 1);
        assert_eq!(
            first[0].widget,
            search.search_empty.clone().upcast::<gtk::Widget>()
        );
        assert_eq!(
            first[0].priority,
            gtk::AccessibleAnnouncementPriority::Medium
        );
        assert!(first[0].message.contains("nonexistent"));

        // Repeated empty syncs (e.g. further typing or 1-second polls) do not spam announcements.
        let repeat = crate::announce::capture_announcements(|| {
            search.sync_empty_state(true, "nonexistent2", &[]);
        });
        assert!(repeat.is_empty());

        // Leaving empty state does not emit an empty announcement.
        let cleared = crate::announce::capture_announcements(|| {
            search.sync_empty_state(false, "", &[]);
        });
        assert!(!search.search_empty.is_visible());
        assert!(cleared.is_empty());

        // Re-entering empty state announces once again.
        let again = crate::announce::capture_announcements(|| {
            search.sync_empty_state(true, "other", &[]);
        });
        assert_eq!(again.len(), 1);
        assert!(again[0].message.contains("other"));

        win.close();
        crate::util::tests::pump_events();
    });
}

#[test]
fn queued_sessions_popover_lists_all_sessions_and_routes_cancel_by_start_ts_gtk() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use adw::prelude::*;
    use deepwork_core::model::LockKind;

    use crate::queued_sessions::derive_queued_sessions_state;
    use crate::util::tests::{pump_events, run_on_gtk_thread};

    use super::build_queued_sessions_menu_button;

    if !crate::util::tests::has_display() {
        return;
    }

    run_on_gtk_thread(|| {
        fn collect_buttons(w: &gtk::Widget, out: &mut Vec<gtk::Button>) {
            if let Ok(btn) = w.clone().downcast::<gtk::Button>() {
                out.push(btn);
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                collect_buttons(&ch, out);
                c = ch.next_sibling();
            }
        }

        fn find_scrolled_window(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
            if let Ok(sw) = w.clone().downcast::<gtk::ScrolledWindow>() {
                return Some(sw);
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Some(found) = find_scrolled_window(&ch) {
                    return Some(found);
                }
                c = ch.next_sibling();
            }
            None
        }

        let s1 = 1_800_000_000.0;
        let s2 = s1 + 7200.0;
        let mut active_block = BlockStatus {
            id: "work".into(),
            config: BlockConfig {
                name: "Deep Work".into(),
                ..Default::default()
            },
            active: true,
            upcoming_sessions: vec![[s1, s1 + 1800.0], [s2, s2 + 3600.0]],
            ..Default::default()
        };

        let cancelled = Rc::new(RefCell::new(Vec::<f64>::new()));
        let cancelled_cb = cancelled.clone();
        let state = derive_queued_sessions_state(&active_block).expect("queued state");
        let menu_btn = build_queued_sessions_menu_button(&state, move |ts, _| {
            cancelled_cb.borrow_mut().push(ts);
        });

        let popover = menu_btn.popover().expect("popover attached");
        let pop_child = popover.child().expect("popover content");
        let scroller = find_scrolled_window(&pop_child).expect("scrollable popover list");
        assert!(scroller.max_content_height() > 0);

        let mut buttons = Vec::new();
        collect_buttons(&pop_child, &mut buttons);
        assert_eq!(buttons.len(), 2, "expected one Cancel button per session");

        // Trigger the second session's Cancel button and verify exact start_ts.
        buttons[1].emit_clicked();
        pump_events();
        assert_eq!(*cancelled.borrow(), vec![s2]);

        // Strict locked block shows no Cancel buttons in the popover.
        active_block.config.lock = LockKind::Strict;
        active_block.settings_locked = true;
        let locked_state = derive_queued_sessions_state(&active_block).expect("locked state");
        let locked_btn = build_queued_sessions_menu_button(&locked_state, |_, _| {});
        let locked_pop = locked_btn.popover().expect("locked popover");
        let mut locked_buttons = Vec::new();
        collect_buttons(&locked_pop.child().unwrap(), &mut locked_buttons);
        assert!(
            locked_buttons.is_empty(),
            "strict lock should show locked indicator pills instead of Cancel buttons"
        );
    });
}

#[test]
fn queued_sessions_menu_focus_survives_rebuild_listbox_when_closed_and_open_gtk() {
    use adw::prelude::*;

    use crate::queued_sessions::derive_queued_sessions_state;
    use crate::util::tests::{pump_events, run_on_gtk_thread};
    use crate::util::{WrappingActionRow, dot, rebuild_listbox, set_row_key};

    use super::build_queued_sessions_menu_button;

    if !crate::util::tests::has_display() {
        return;
    }

    run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let s1 = 1_800_000_000.0;
        let make_row = |id: &str, name: &str| -> (gtk::ListBoxRow, gtk::MenuButton) {
            let block = BlockStatus {
                id: id.into(),
                config: BlockConfig {
                    name: name.into(),
                    ..Default::default()
                },
                active: true,
                upcoming_sessions: vec![[s1, s1 + 1800.0], [s1 + 7200.0, s1 + 9000.0]],
                ..Default::default()
            };
            let state = derive_queued_sessions_state(&block).unwrap();
            let wrap = WrappingActionRow::new(name, Some("Active"), true);
            set_row_key(&wrap.row, id);
            wrap.add_prefix(&dot("blue"));
            let menu_btn = build_queued_sessions_menu_button(&state, |_, _| {});
            wrap.add_action(&menu_btn);
            (wrap.row, menu_btn)
        };

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        let fallback_btn = gtk::Button::with_label("Fallback");
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root_box.append(&fallback_btn);
        root_box.append(&list);

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(400)
            .content(&root_box)
            .build();
        win.present();
        pump_events();

        let (r1, _m1) = make_row("work", "Work");
        let (r2, m2) = make_row("social", "Social");
        list.append(&r1);
        list.append(&r2);
        pump_events();

        // 1. Focus on closed queued-sessions button survives rebuild_listbox.
        assert!(m2.grab_focus());
        pump_events();

        rebuild_listbox(&list, &[fallback_btn.upcast_ref()], |l| {
            let (ra, _) = make_row("work", "Work");
            let (rb, _) = make_row("social", "Social");
            l.append(&ra);
            l.append(&rb);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after closed rebuild");
        let is_in_queued_menu = focused.widget_name().as_str() == "dw-ctrl:queued-sessions"
            || focused
                .parent()
                .is_some_and(|p| p.widget_name().as_str() == "dw-ctrl:queued-sessions");
        assert!(
            is_in_queued_menu,
            "focus should restore to queued-sessions button when popover was closed"
        );

        // 2. Focus inside an open queued-sessions popover also restores cleanly.
        let rebuilt_row = list.row_at_index(1).expect("social row");
        fn find_menu_button(w: &gtk::Widget) -> Option<gtk::MenuButton> {
            if let Ok(btn) = w.clone().downcast::<gtk::MenuButton>() {
                return Some(btn);
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Some(found) = find_menu_button(&ch) {
                    return Some(found);
                }
                c = ch.next_sibling();
            }
            None
        }
        let open_menu =
            find_menu_button(rebuilt_row.upcast_ref()).expect("queued-sessions MenuButton");
        open_menu.popup();
        pump_events();

        rebuild_listbox(&list, &[fallback_btn.upcast_ref()], |l| {
            let (ra, _) = make_row("work", "Work");
            let (rb, _) = make_row("social", "Social");
            l.append(&ra);
            l.append(&rb);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after open rebuild");
        let is_in_queued_menu = focused.widget_name().as_str() == "dw-ctrl:queued-sessions"
            || focused
                .parent()
                .is_some_and(|p| p.widget_name().as_str() == "dw-ctrl:queued-sessions");
        assert!(
            is_in_queued_menu,
            "focus should restore to queued-sessions button when popover was open"
        );

        win.close();
        pump_events();
    });
}
