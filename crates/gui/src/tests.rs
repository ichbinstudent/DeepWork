use deepwork_core::model::LockKind;
use deepwork_core::protocol::Event;

use crate::platform::tray_menu::test_util::block;

use super::{
    TrayStartDecision, build_notification, notification_id, notification_spec, tray_start_decision,
};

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
fn site_blocked_event_uses_single_replacement_id_and_focus_action() {
    let ev = event(1, "site_blocked");
    let spec = notification_spec(&ev);
    assert_eq!(
        spec,
        Some(("deepwork-site_blocked".to_string(), Some("app.open-focus")))
    );

    // Constructing the gio::Notification with the default action succeeds headlessly.
    let (id, action) = spec.unwrap();
    assert_eq!(id, "deepwork-site_blocked");
    let _notification = build_notification(&ev.title, &ev.body, action);
}

#[test]
fn existing_event_kinds_preserve_shared_notification_ids() {
    assert_eq!(
        notification_spec(&event(1, "app_blocked")),
        Some(("deepwork-app_blocked".to_string(), None))
    );
    assert_eq!(
        notification_spec(&event(2, "block_started")),
        Some(("deepwork-block_started".to_string(), None))
    );
    assert_eq!(
        notification_spec(&event(3, "block_ended")),
        Some(("deepwork-block_ended".to_string(), None))
    );
    assert_eq!(notification_spec(&event(4, "unknown_event")), None);
}

#[test]
fn locked_blocks_require_confirmation_for_tray_start_and_add_time() {
    for lock in LockKind::ALL {
        let mut idle = block(false, false);
        idle.config.lock = lock;
        let expected_start = if lock == LockKind::None {
            TrayStartDecision::Execute(120)
        } else {
            TrayStartDecision::Confirm(120)
        };
        assert_eq!(tray_start_decision(&idle, 120, false), expected_start);

        let mut active = block(true, lock != LockKind::None);
        active.config.lock = lock;
        let expected_add = if lock == LockKind::None {
            TrayStartDecision::Execute(60)
        } else {
            TrayStartDecision::Confirm(60)
        };
        assert_eq!(tray_start_decision(&active, 60, true), expected_add);
    }

    // An active block marked locked requires confirmation even if lock is None.
    let mut locked_none = block(true, true);
    locked_none.config.lock = LockKind::None;
    assert_eq!(
        tray_start_decision(&locked_none, 15, true),
        TrayStartDecision::Confirm(15)
    );
}
