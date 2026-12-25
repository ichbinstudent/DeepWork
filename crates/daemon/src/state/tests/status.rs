use super::*;
use deepwork_core::protocol::{Response, StateRecoveryOutcome, StateRecoveryStatus};

/// The status as the app gets it: its text and what is in it.
#[track_caller]
fn wire(d: &mut Daemon, known_config_version: Option<u64>, now: f64) -> (String, Status) {
    let request = Request::Status {
        known_config_version,
    };
    let answer = d.handle_to_wire(request, now);
    let status: Response<Status> = serde_json::from_slice(&answer).unwrap();
    assert!(status.ok);
    (String::from_utf8(answer).unwrap(), status.data)
}

#[test]
fn refusals_have_codes() {
    let mut d = one(with_lock(sites(), LockKind::Strict));
    d.refuse(Request::start(ID, 0), T, InvalidInput);
    assert_eq!(d.handle(Request::start(ID, 10), T).error_code, None);
    d.refuse(Request::stop(ID), T + STRICT_UNDO_GRACE + 1.0, Locked);
    d.caps.freeze = false;
    d.refuse(Request::Freeze { minutes: 10 }, T, Unsupported);
    d.refuse(Request::delete("missing"), T, NotFound);
}

/// The version counts changes of blocks and settings, and nothing else.
#[test]
fn config_version() {
    let mut d = Daemon::fresh();
    assert_eq!(d.status(T).config_version, 1);
    let id = d.id(Request::create(with_lock(sites(), LockKind::None)), T);
    assert_eq!(d.status(T).config_version, 2);

    d.ok(Request::start(&id, 10), T);
    d.refuse(Request::stop(&id), T, Cooldown);
    d.ok(Request::stop(&id), T + EXIT_COOLDOWN_SECONDS);
    d.refuse(Request::update("missing", sites()), T, ());
    assert_eq!(d.status(T).config_version, 2);

    let changes = [
        d.edit(|c| c.websites.push("example.com".into())),
        d.set(|s| s.https_filter = true),
        Request::delete(id),
    ];
    for (request, version) in changes.into_iter().zip(3..) {
        d.ok(request, T);
        assert_eq!(d.status(T).config_version, version);
    }
}

#[test]
fn known_configs_are_left_out() {
    let mut d = one(make!(
        BlockConfig, name: "Work", websites: ["reddit.com", "news.ycombinator.com"],
        apps: ["steam"],
    ));
    d.ok(Request::start(ID, 30), T);
    let version = d.config_version;
    for (known, omitted) in [
        (None, false),
        (Some(version - 1), false),
        (Some(version), true),
    ] {
        let (text, status) = wire(&mut d, known, T + 5.0);
        for config in ["reddit.com", "news.ycombinator.com", "\"config\""] {
            assert_eq!(text.contains(config), !omitted, "{config}");
        }
        assert_eq!(status.configs_omitted, omitted);
        assert_eq!(status.config_version, version);
        let block = &status.blocks[0];
        assert_eq!(block.config.websites.len(), if omitted { 0 } else { 2 });
        assert_eq!(block.effective_website_count, 2);
        assert_eq!(block.effective_app_count, 1);
        assert!(block.active && block.enforcing);
    }
}

/// The status is written without a copy of it, but has the same content.
#[test]
fn every_state_reaches_the_app() {
    let mut d = Daemon::fresh();
    let mut started = |config| {
        let id = d.id(Request::create(config), T);
        d.ok(Request::start(&id, 60), T);
        id
    };
    let strict = started(make!(
        BlockConfig, name: "Strict", websites: ["reddit.com", "x.com"], apps: ["steam"],
        lock: LockKind::Strict, allowance_minutes: 15,
    ));
    let cooldown = started(make!(
        BlockConfig, ..sites(), name: "Cooldown", lock: LockKind::Cooldown, cooldown_minutes: 5,
    ));
    let open = started(make!(BlockConfig, ..sites(), name: "Open", lock: LockKind::None));
    d.ok(Request::take_break(&strict, 2), T + 1.0);
    d.ok(Request::end_break(&strict), T + 2.0);
    d.ok(Request::cooldown(&cooldown), T + 2.0);
    d.refuse(Request::stop(open), T + 2.0, Cooldown);

    let now = T + 3.0;
    let (_, status) = wire(&mut d, None, now);
    assert_eq!(status, d.status(now));
    let [strict, cooldown, open] = &status.blocks[..] else {
        panic!()
    };
    assert!(strict.undo_grace_until > now && strict.break_cooldown_until > now);
    assert_eq!(strict.effective_website_count, 2);
    assert_eq!(strict.effective_app_count, 1);
    assert!(cooldown.locked && cooldown.session_locked && cooldown.settings_locked);
    assert_eq!(cooldown.lock_reason, Some(LockKind::Cooldown));
    assert!(cooldown.cooldown_unlock_at > now);
    assert_eq!(cooldown.cooldown_claim_until, 0.0);
    assert!(!open.locked && open.exit_cooldown_until > now);
    assert_eq!(open.exit_cooldown_action, Some(ExitCooldownAction::Stop));

    // The first can't be undone any more, and the second unlocked.
    let now = T + 303.0;
    let (_, status) = wire(&mut d, None, now);
    assert_eq!(status, d.status(now));
    let [strict, cooldown, _] = &status.blocks[..] else {
        panic!()
    };
    assert!(strict.locked && strict.session_locked && strict.settings_locked);
    assert_eq!(strict.lock_reason, Some(LockKind::Strict));
    assert_eq!(strict.undo_grace_until, 0.0);
    assert!(cooldown.cooldown_unlock_at > 0.0);
    assert!(cooldown.cooldown_claim_until > now);
}

#[test]
fn restored_data_is_reported_until_dismissed() {
    let mut d = Daemon::new_at(
        Persisted::default(),
        "b".into(),
        Capabilities::all("test"),
        T,
    );
    let missing = |d: &mut Daemon| {
        let (text, status) = wire(d, None, T);
        assert!(!text.contains("state_recovery"));
        assert_eq!(status.state_recovery, None);
    };
    missing(&mut d);
    let notice = Some(StateRecoveryStatus {
        outcome: StateRecoveryOutcome::RestoredFromBackup,
        reason: "The data could not be read.".into(),
        corrupt_path: Some("/var/lib/deepwork/state.json.corrupt".into()),
    });
    d.state_recovery = notice.clone();
    for known in [None, Some(d.config_version)] {
        assert_eq!(wire(&mut d, known, T).1.state_recovery, notice);
    }
    (d.config_dirty, d.runtime_dirty) = (false, false);
    d.ok(Request::DismissStateRecovery, T);
    assert!(!d.config_dirty && !d.runtime_dirty);
    missing(&mut d);
}
