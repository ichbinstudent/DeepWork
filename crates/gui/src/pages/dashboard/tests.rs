use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::BlockStatus;

use super::{BreakRingTracker, count_allowed_sites, format_focus_subtitle};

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
    use std::collections::BTreeSet;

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
