use super::*;

#[test]
fn validate_protect_date_rejects_past_and_unlocked() {
    let now = 1_700_000_000.0;
    assert_eq!(
        validate_protect_date(now - 1.0, now, LockKind::Strict),
        Err("Pick a date in the future")
    );
    assert_eq!(
        validate_protect_date(now, now, LockKind::Strict),
        Err("Pick a date in the future")
    );
    assert_eq!(
        validate_protect_date(now + 3600.0, now, LockKind::None),
        Err("Choose a lock type first")
    );
    assert_eq!(
        validate_protect_date(now + 3600.0, now, LockKind::Strict),
        Ok(())
    );
    assert_eq!(
        validate_protect_date(now + MAX_PROTECT_SECONDS, now, LockKind::Strict),
        Ok(())
    );
    assert_eq!(
        validate_protect_date(now + MAX_PROTECT_SECONDS + 1.0, now, LockKind::Strict),
        Err("Protection date can be at most 90 days from now")
    );
}

#[test]
fn initial_protect_date_prefers_future_timestamp_or_tomorrow() {
    let now = deepwork_core::now();
    let future = now + 10.0 * 86_400.0;
    let expected_future = glib::DateTime::from_unix_local(future as i64).unwrap();
    let resolved = initial_protect_date(future, now).unwrap();
    assert_eq!(
        (resolved.year(), resolved.month(), resolved.day_of_month()),
        (
            expected_future.year(),
            expected_future.month(),
            expected_future.day_of_month()
        )
    );

    let expected_tomorrow = glib::DateTime::now_local().unwrap().add_days(1).unwrap();
    let fallback = initial_protect_date(0.0, now).unwrap();
    assert_eq!(
        (fallback.year(), fallback.month(), fallback.day_of_month()),
        (
            expected_tomorrow.year(),
            expected_tomorrow.month(),
            expected_tomorrow.day_of_month()
        )
    );
}
