use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Status};

use super::BlockListTracker;

struct TestKey {
    id: String,
    active: bool,
}

fn block(id: &str, name: &str, active: bool) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            ..Default::default()
        },
        active,
        ..Default::default()
    }
}

fn status(config_version: u64, blocks: Vec<BlockStatus>) -> Status {
    Status {
        config_version,
        blocks,
        ..Default::default()
    }
}

fn check(tracker: &mut BlockListTracker<TestKey>, s: &Status) -> bool {
    tracker.changed(
        s,
        |k, b| k.id == b.id && k.active == b.active,
        |b| TestKey {
            id: b.id.clone(),
            active: b.active,
        },
    )
}

#[test]
fn initial_poll_rebuilds_even_when_empty_then_stabilizes() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let empty = status(1, vec![]);

    assert!(check(&mut tracker, &empty));
    assert!(!check(&mut tracker, &empty));
}

#[test]
fn unchanged_poll_skips_key_builder() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let s = status(3, vec![block("a", "Focus", true)]);

    assert!(check(&mut tracker, &s));

    let mut built = 0usize;
    let changed = tracker.changed(
        &s,
        |k, b| k.id == b.id && k.active == b.active,
        |b| {
            built += 1;
            TestKey {
                id: b.id.clone(),
                active: b.active,
            }
        },
    );
    assert!(!changed);
    assert_eq!(built, 0);
}

#[test]
fn config_version_bump_triggers_rebuild_even_with_matching_keys() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let s1 = status(1, vec![block("a", "Focus", false)]);
    let s2 = status(2, vec![block("a", "Focus", false)]);

    assert!(check(&mut tracker, &s1));
    assert!(!check(&mut tracker, &s1));
    assert!(check(&mut tracker, &s2));
    assert!(!check(&mut tracker, &s2));
}

#[test]
fn legacy_config_version_zero_detects_config_changes_and_clears_on_upgrade() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let s0_a = status(0, vec![block("a", "Work", false)]);
    let s0_b = status(0, vec![block("a", "Deep Work", false)]);

    assert!(check(&mut tracker, &s0_a));
    assert!(!check(&mut tracker, &s0_a));
    assert!(!tracker.legacy_config_sig.is_empty());

    // Config change with config_version == 0 triggers rebuild via legacy signature.
    assert!(check(&mut tracker, &s0_b));
    assert!(!check(&mut tracker, &s0_b));

    // Transitioning from config_version 0 to nonzero clears legacy_config_sig.
    let s1_a = status(1, vec![block("a", "Deep Work", false)]);
    assert!(check(&mut tracker, &s1_a));
    assert!(tracker.legacy_config_sig.is_empty());

    // Subsequent config-only changes without a config_version bump are ignored
    // because legacy_config_sig is no longer computed.
    let s1_b = status(1, vec![block("a", "Renamed", false)]);
    assert!(!check(&mut tracker, &s1_b));
}

#[test]
fn block_length_and_order_changes_trigger_rebuild() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let one = status(5, vec![block("a", "A", false)]);
    let two = status(5, vec![block("a", "A", false), block("b", "B", false)]);
    let reordered = status(5, vec![block("b", "B", false), block("a", "A", false)]);

    assert!(check(&mut tracker, &one));
    assert!(check(&mut tracker, &two));
    assert!(!check(&mut tracker, &two));
    assert!(check(&mut tracker, &reordered));
    assert!(!check(&mut tracker, &reordered));
    assert!(check(&mut tracker, &one));
}

#[test]
fn key_field_change_triggers_rebuild() {
    let mut tracker = BlockListTracker::<TestKey>::default();
    let idle = status(4, vec![block("a", "Focus", false)]);
    let active = status(4, vec![block("a", "Focus", true)]);

    assert!(check(&mut tracker, &idle));
    assert!(!check(&mut tracker, &idle));
    assert!(check(&mut tracker, &active));
    assert!(!check(&mut tracker, &active));
}
