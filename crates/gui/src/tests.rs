use deepwork_core::protocol::Event;

use super::notification_id;

fn event(seq: u64, kind: &str) -> Event {
    Event {
        seq,
        ts: 1_800_000_000.0,
        kind: kind.into(),
        title: "Title".into(),
        body: "Body".into(),
    }
}

#[test]
fn block_warning_events_use_distinct_notification_ids() {
    let first = notification_id(&event(10, "block_warning"));
    let second = notification_id(&event(11, "block_warning"));
    assert_eq!(first.as_deref(), Some("deepwork-block-warning-10"));
    assert_eq!(second.as_deref(), Some("deepwork-block-warning-11"));
    assert_ne!(first, second);
}

#[test]
fn existing_event_kinds_preserve_shared_notification_ids() {
    assert_eq!(
        notification_id(&event(1, "app_blocked")).as_deref(),
        Some("deepwork-app_blocked")
    );
    assert_eq!(
        notification_id(&event(2, "block_started")).as_deref(),
        Some("deepwork-block_started")
    );
    assert_eq!(
        notification_id(&event(3, "block_ended")).as_deref(),
        Some("deepwork-block_ended")
    );
    assert_eq!(notification_id(&event(4, "unknown_event")), None);
}
