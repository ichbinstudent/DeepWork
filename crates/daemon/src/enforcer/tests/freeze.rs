use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::state::Plan;

use super::TestHarness;

#[test]
fn freeze_lock_errors_surface_on_transitions_and_clear_on_recovery() {
    let mut h = TestHarness::immediate("lock-errors");
    let frozen = Plan {
        frozen: true,
        ..Plan::default()
    };

    // First failure records the error and emits once.
    *h.lock_result.lock().unwrap() = Err("no locker".into());
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 1);
    assert_eq!(h.enforcer.last_lock_error.as_deref(), Some("no locker"));

    // Repeating the same error suppresses duplicate log output.
    assert_eq!(h.enforcer.record_lock_result(Err("no locker".into())), None);
    // A different error message surfaces on transition.
    assert_eq!(
        h.enforcer.record_lock_result(Err("loginctl failed".into())),
        Some("loginctl failed")
    );
    assert_eq!(
        h.enforcer.last_lock_error.as_deref(),
        Some("loginctl failed")
    );

    // Retry after 2s with recovery clears last_lock_error.
    *h.lock_result.lock().unwrap() = Ok(());
    h.enforcer.last_lock = Some(Instant::now() - Duration::from_secs(3));
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 2);
    assert_eq!(h.enforcer.last_lock_error, None);

    // Failing again after recovery emits again.
    assert_eq!(
        h.enforcer.record_lock_result(Err("no locker".into())),
        Some("no locker")
    );

    // Thawing resets last_lock and last_lock_error so a new freeze locks immediately.
    h.enforcer.apply(&Plan::default());
    assert!(h.enforcer.last_lock.is_none());
    assert!(h.enforcer.last_lock_error.is_none());

    *h.lock_result.lock().unwrap() = Err("still broken".into());
    h.enforcer.apply(&frozen);
    assert_eq!(h.locks.load(Ordering::SeqCst), 3);
    assert_eq!(h.enforcer.last_lock_error.as_deref(), Some("still broken"));
}
