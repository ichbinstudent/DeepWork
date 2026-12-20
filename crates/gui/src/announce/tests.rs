use super::*;

#[test]
fn suppresses_initial_state_when_not_alert() {
    let mut a = Announcer::new();
    // Initial poll is recorded silently.
    assert!(!a.check_change("hero_state", "idle", false));
    // Repeated identical 1-second polls stay silent.
    assert!(!a.check_change("hero_state", "idle", false));
    // Transition announces once.
    assert!(a.check_change("hero_state", "focus:15:30", false));
    // Subsequent unchanged ticks stay silent.
    assert!(!a.check_change("hero_state", "focus:15:30", false));
    // Transitioning back announces once.
    assert!(a.check_change("hero_state", "idle", false));
}

#[test]
fn announces_initial_urgent_alert_once() {
    let mut a = Announcer::new();
    // Active urgent alert at startup speaks immediately.
    assert!(a.check_change("service", "offline", true));
    // Repeated offline polls do not repeat speech.
    assert!(!a.check_change("service", "offline", true));
    // Recovery announces once.
    assert!(a.check_change("service", "online", false));
    assert!(!a.check_change("service", "online", false));
    // Dropping offline again announces once.
    assert!(a.check_change("service", "offline", true));
}

#[test]
fn shared_semantic_key_deduplicates_across_pages() {
    let mut a = Announcer::new();
    // Startup: both dashboard and freeze observe not_frozen silently.
    assert!(!a.check_change("freeze_state", "not_frozen", false));
    assert!(!a.check_change("freeze_state", "not_frozen", false));

    // Freeze starts: dashboard announces first, freeze page is deduplicated.
    assert!(a.check_change("freeze_state", "frozen:15:00", false));
    assert!(!a.check_change("freeze_state", "frozen:15:00", false));

    // Freeze ends: dashboard announces first, freeze page is deduplicated.
    assert!(a.check_change("freeze_state", "not_frozen", false));
    assert!(!a.check_change("freeze_state", "not_frozen", false));
}

#[test]
fn record_updates_state_silently() {
    let mut a = Announcer::new();
    a.record("hero_state", "frozen");
    // Transitioning from recorded state to idle after freeze ends can be
    // recorded silently, while transitioning to focus announces.
    assert!(a.check_change("hero_state", "focus:16:00", false));
    a.record("mismatch", "ok");
    assert!(!a.check_change("mismatch", "ok", false));
    assert!(a.check_change("mismatch", "mismatch:0.2.0", true));
}

#[test]
fn search_match_counting_and_formatting() {
    let haystacks: Vec<String> = vec![
        "firefox web browser".into(),
        "discord chat".into(),
        "steam games".into(),
    ];
    assert_eq!(count_search_matches(&haystacks, ""), 3);
    assert_eq!(count_search_matches(&haystacks, "FIRE"), 1);
    assert_eq!(count_search_matches(&haystacks, "a"), 2);
    assert_eq!(count_search_matches(&haystacks, "zzz"), 0);

    assert_eq!(
        format_search_announcement(0, "installed"),
        "No matching installed apps"
    );
    assert_eq!(
        format_search_announcement(1, "running"),
        "1 matching running app"
    );
    assert_eq!(
        format_search_announcement(4, "installed"),
        "4 matching installed apps"
    );

    assert_eq!(
        format_domain_search_announcement(0, "website", "websites"),
        "No matching websites"
    );
    assert_eq!(
        format_domain_search_announcement(1, "website", "websites"),
        "1 matching website"
    );
    assert_eq!(
        format_domain_search_announcement(7, "website exception", "website exceptions"),
        "7 matching website exceptions"
    );
}

#[test]
fn duration_announcement_is_plain_text() {
    let msg = format_duration_announcement("1 h", "until 15:30");
    assert_eq!(msg, "1 h, until 15:30");
    assert!(!msg.contains('·'));
    assert!(!msg.contains('<'));
}

#[test]
fn clear_resets_tracked_key_for_reopened_dialog() {
    let mut a = Announcer::new();
    a.record("exit_cooldown", "starting");
    assert!(a.check_change("exit_cooldown", "counting", false));
    assert!(!a.check_change("exit_cooldown", "counting", false));

    a.clear("exit_cooldown");
    a.record("exit_cooldown", "starting");
    assert!(a.check_change("exit_cooldown", "counting", false));
}

#[test]
fn at_context_announce_support_allows_known_safe_backends_only() {
    assert!(at_context_supports_announce("GtkAtSpiContext"));
    assert!(at_context_supports_announce("GtkMacOSATContext"));
    assert!(!at_context_supports_announce("GtkAccessKitContext"));
    assert!(!at_context_supports_announce("GtkTestATContext"));
    assert!(!at_context_supports_announce("GtkATContext"));
}
