use super::*;

/// Windows may show news later, but not warnings and errors.
#[test]
fn only_news_can_wait_for_quiet_time() {
    for (urgency, flags) in [
        (
            NotificationUrgency::Info,
            NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
        ),
        (NotificationUrgency::Warning, NIIF_WARNING),
        (NotificationUrgency::Error, NIIF_ERROR),
    ] {
        assert_eq!(info_flags(urgency), flags);
    }
    let quiet = NIIF_RESPECT_QUIET_TIME;
    assert_eq!(
        (NIIF_WARNING | NIIF_ERROR) & quiet,
        NOTIFY_ICON_INFOTIP_FLAGS(0)
    );
}

/// A taskbar that missed a message would show it as outdated for hours otherwise.
#[test]
fn the_taskbar_hears_of_changes_at_once_and_of_the_rest_now_and_then() {
    let start = Instant::now();
    let after = |secs| start + Duration::from_secs(secs);
    assert!(must_tell(false, None, start));
    assert!(must_tell(true, Some(start), start));
    assert!(!must_tell(false, Some(start), after(1)));
    assert!(must_tell(false, Some(start), after(5)));
}

#[test]
fn a_click_on_a_notification_opens_its_page_once() {
    let target = Cell::new(Some("freeze"));
    for page in [Some("freeze"), None] {
        let action = resolve_balloon_event(NIN_BALLOONUSERCLICK, &target);
        assert_eq!(action, Some(Action::Open(page)));
        assert_eq!(target.get(), None);
    }
    for event in [NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT] {
        target.set(Some("focus"));
        assert_eq!(resolve_balloon_event(event, &target), None);
        assert_eq!(target.get(), None);
    }
}
