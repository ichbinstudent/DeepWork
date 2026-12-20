use super::super::*;
use super::shared;

#[test]
fn connections_beyond_the_limit_are_refused() {
    let shared = shared();
    // One user gets 3 of the 4: never all of them.
    let a = Slot::take(&shared, 1000).unwrap();
    let _b = Slot::take(&shared, 1000).unwrap();
    let _c = Slot::take(&shared, 1000).unwrap();
    assert!(Slot::take(&shared, 1000).is_none());
    let _d = Slot::take(&shared, 1001).unwrap();
    assert!(Slot::take(&shared, 1001).is_none());
    drop(a);
    assert!(Slot::take(&shared, 1000).is_some());
}

#[test]
fn two_stage_slot_reservation_and_rollback() {
    let shared = shared(); // max = 4, per_user = 3

    // Unassigned global slot (e.g. unknown UID): increments total, leaves per_user empty,
    // and rolls back total cleanly on drop.
    let unknown = Slot::take_global(&shared).unwrap();
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 1);
        assert!(slots.per_user.is_empty());
    }
    drop(unknown);
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 0);
        assert!(slots.per_user.is_empty());
    }

    // Reserve and assign up to per_user limit (3) for uid 1000.
    let mut s1 = Slot::take_global(&shared).unwrap();
    assert!(s1.assign_user(1000));
    // Re-assigning an already-assigned slot is refused.
    assert!(!s1.assign_user(1000));
    let mut s2 = Slot::take_global(&shared).unwrap();
    assert!(s2.assign_user(1000));
    let mut s3 = Slot::take_global(&shared).unwrap();
    assert!(s3.assign_user(1000));

    // Fourth global slot succeeds (total = 4 <= max), but assigning uid 1000 fails
    // because per_user = 3 is exhausted.
    let mut over_user = Slot::take_global(&shared).unwrap();
    assert!(Slot::take_global(&shared).is_none()); // global limit exhausted
    assert!(!over_user.assign_user(1000));
    drop(over_user);

    // Dropping the failed per-user slot restored total to 3 without touching per_user[1000].
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 3);
        assert_eq!(slots.per_user.get(&1000), Some(&3));
    }

    // Another user (1001) can still take the remaining global slot.
    let mut s4 = Slot::take_global(&shared).unwrap();
    assert!(s4.assign_user(1001));
    assert!(Slot::take_global(&shared).is_none());

    // Dropping all slots restores total to 0 and clears per_user map.
    drop(s1);
    drop(s2);
    drop(s3);
    drop(s4);
    {
        let slots = shared.slots.lock().unwrap();
        assert_eq!(slots.total, 0);
        assert!(slots.per_user.is_empty());
    }
}

#[test]
fn max_connections_respects_rlimit_nofile() {
    // Normal limits reserve 256 descriptors and budget 2 per connection.
    assert_eq!(max_connections_for(320), 32);
    assert_eq!(max_connections_for(512), 128);
    assert_eq!(max_connections_for(1024), 384);
    assert_eq!(max_connections_for(4096), 1920);
    // Upper bound is capped at 4096.
    assert_eq!(max_connections_for(10_000), 4096);
    assert_eq!(max_connections_for(usize::MAX), 4096);
    // Small limits never exceed RLIMIT_NOFILE.
    for files in [0, 1, 2, 10, 32, 63, 64, 128, 256, 319] {
        let max = max_connections_for(files);
        assert!(
            max * 2 <= files,
            "max_connections_for({files}) = {max} exceeds {files} descriptors"
        );
    }
    for files in [320, 512, 1024, 4096, 65536] {
        let max = max_connections_for(files);
        assert!(
            max * 2 + 256 <= files,
            "max_connections_for({files}) = {max} leaves less than 256 headroom"
        );
    }

    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
    );
    let files = usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX);
    let max = max_connections();
    assert!(max <= 4096);
    assert!(max * 2 <= files);
}
