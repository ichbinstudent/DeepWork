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
