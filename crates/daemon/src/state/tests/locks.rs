use super::*;
use crate::state::locks::{CHALLENGE_RATE_WINDOW, check_challenge_rate_limit};
use deepwork_core::model::{COOLDOWN_CLAIM_MAX_EXTENSIONS, COOLDOWN_CLAIM_MAX_LIFETIME};

/// A block that runs since `T`.
fn running(lock: LockKind, minutes: u32) -> Daemon {
    let config = make!(
        BlockConfig, ..sites(), lock: lock, random_length: 24, cooldown_minutes: 5,
    );
    let mut d = one(config);
    d.ok(Request::start(ID, minutes), T);
    d.step(T);
    d
}

/// The same with a password, which is returned with a wrong one.
fn running_with_password(minutes: u32) -> (Daemon, String, String) {
    let (mut d, password, wrong) = one_with_password(sites());
    d.ok(Request::start(ID, minutes), T);
    (d, password, wrong)
}

fn text(d: &mut Daemon, now: f64) -> String {
    d.id(Request::challenge(ID, InSession), now)
}

fn unlock(text: impl Into<String>) -> Request {
    Request::unlock(ID, text, InSession)
}

/// Gives a password that has yet to be checked.
fn begin(d: &mut Daemon, password: &str, now: f64) -> Result<String, Response> {
    match d.begin_unlock(ID, password, InSession, now) {
        UnlockStep::VerifyPassword { hash } => Ok(hash),
        UnlockStep::Done(answer) => Err(answer),
    }
}

/// The countdown: when it's over, when it was the first time, and how often
/// it was kept.
fn countdown(d: &mut Daemon) -> (f64, f64, u32) {
    let rt = d.rt();
    (
        rt.cooldown_unlock_at,
        rt.cooldown_unlock_first_ready_at,
        rt.cooldown_unlock_extensions,
    )
}

#[test]
fn random_lock_flow() {
    let mut d = one(make!(BlockConfig, ..sites(), lock: LockKind::Random, random_length: 10));
    d.ok(Request::start(ID, 60), T);
    d.step(T);
    d.refuse(Request::stop(ID), T + 5.0, ());
    d.refuse(Request::delete(ID), T + 5.0, ());
    d.refuse(d.edit(|c| c.websites.clear()), T + 5.0, ());
    d.ok(d.edit(|c| c.websites.push("youtube.com".into())), T + 5.0);

    let first = text(&mut d, T + 6.0);
    assert_eq!(
        first.len(),
        deepwork_core::model::MIN_RANDOM_LENGTH as usize
    );
    // After a wrong answer there is a new text.
    d.refuse(unlock(&first[1..]), T + 12.0, ());
    let second = text(&mut d, T + 12.5);
    assert_ne!(second, first);
    d.ok(unlock(second), T + 20.0);
    d.ok(Request::stop(ID), T + 21.0);
    assert!(d.step(T + 22.0).domains.is_empty());
}

#[test]
fn random_texts_have_to_be_typed_in_time() {
    let mut d = running(LockKind::Random, 60);
    let first = text(&mut d, T + 1.0);
    assert_eq!(first.len(), 24);
    // Faster than anyone types; then the old text is worthless.
    d.refuse(unlock(&first), T + 1.2, "too quickly");
    d.refuse(unlock(&first), T + 20.0, ());
    let second = text(&mut d, T + 20.1);
    assert!(second.len() == 24 && second != first);

    let expired = T + 20.1 + RANDOM_CHALLENGE_TTL + 1.0;
    d.refuse(unlock(&second), expired, "expired");
    assert_ne!(text(&mut d, expired + 0.1), second);
    let typed = d.type_text(InSession, expired + 30.0);
    assert!(!d.block(typed).session_locked);
}

#[test]
fn old_blocks_can_have_short_random_texts() {
    let mut block = Block::new(make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 8,
    ));
    (block.rt.session_start, block.rt.session_until) = (T, T + 1800.0);
    block.id = ID.into();
    let saved = make!(Persisted, format: STATE_FORMAT, blocks: [block]);
    let mut d = Daemon::booted("boot-1", saved).restarted("boot-1");
    assert_eq!(d.cfg().random_length, 8);
    let short = text(&mut d, T + 1.0);
    assert_eq!(short.len(), 8);
    d.refuse(unlock(short), T + 1.1, ());
    d.type_text(InSession, T + 1.5);
}

#[test]
fn wrong_random_texts_make_the_user_wait() {
    let mut d = running(LockKind::Random, 60);
    let mut now = T + 1.0;
    for _ in 1..RANDOM_FREE_ATTEMPTS {
        let text = text(&mut d, now);
        let error = d.refuse(unlock(text), now + 0.1, ()); // too fast
        assert!(!error.contains("try again in"), "{error}");
        now += 0.2;
    }
    let last = text(&mut d, now);
    d.refuse(unlock(last), now + 0.1, "5 seconds");
    // Then not even the right text counts.
    let right = text(&mut d, now + 0.2);
    d.refuse(unlock(right), now + 4.0, "Too many failed unlock attempts");
    now += FIRST_GUESS_WAIT + 4.0;
    d.refuse(unlock("wrong"), now, "10 seconds");
    let right = text(&mut d, now + 0.5);
    d.ok(unlock(right), now + 11.0);
}

#[test]
fn random_texts_are_rate_limited() {
    let mut d = running(LockKind::Random, 60);
    text(&mut d, T + 1.0);
    d.refuse(Request::challenge(ID, InSession), T + 2.0, "Please wait");
    let mut now = T + 1.0;
    for _ in 1..MAX_CHALLENGE_REQUESTS {
        now += CHALLENGE_MIN_INTERVAL + 0.5;
        text(&mut d, now);
    }
    now += CHALLENGE_MIN_INTERVAL + 0.5;
    d.refuse(
        Request::challenge(ID, InSession),
        now,
        "Too many challenge requests",
    );

    let mut recent = VecDeque::new();
    let mut ask = |shown, now| {
        let before = recent.len();
        let answer = check_challenge_rate_limit(&mut recent, shown, now).map_err(|e| e.message);
        assert_eq!(recent.len() > before, answer.is_ok());
        (answer.err().unwrap_or_default(), recent.len())
    };
    assert_eq!(ask(false, T), (String::new(), 1));
    assert!(ask(true, T + 1.0).0.contains("Please wait"));
    // Without a text on the screen, there is no need to wait.
    assert_eq!(ask(false, T + 1.0), (String::new(), 2));
    let mut now = T + 1.0;
    for _ in 2..MAX_CHALLENGE_REQUESTS {
        now += CHALLENGE_MIN_INTERVAL + 1.0;
        assert_eq!(ask(true, now).0, "");
    }
    let (error, count) = ask(true, now + CHALLENGE_MIN_INTERVAL + 1.0);
    assert!(error.contains("Too many challenge requests"), "{error}");
    assert_eq!(count, MAX_CHALLENGE_REQUESTS);

    // Old requests don't count anymore.
    let after = T + CHALLENGE_RATE_WINDOW;
    assert!(check_challenge_rate_limit(&mut recent, true, after).is_ok());
    assert!(recent[0] > T && recent.back() == Some(&after), "{recent:?}");
}

#[test]
fn password_lock_flow() {
    let locked = make!(BlockConfig, ..sites(), lock: LockKind::Password);
    Daemon::fresh().refuse(Request::create(locked), T, ());
    let (mut d, password, wrong) = running_with_password(60);
    d.refuse(unlock(wrong), T + 1.0, ());
    d.ok(unlock(password), T + 1.0);
    let block = d.block(T + 2.0);
    assert!(!block.session_locked && block.settings_locked);
}

/// Wrong passwords: a few are free, then everyone waits longer and longer
/// between guesses, up to five minutes.
#[test]
fn guessing_passwords_gets_slow() {
    let (mut d, password, wrong) = running_with_password(600);
    let guess = |d: &mut Daemon, password: &str, now| {
        d.handle(unlock(password), now).error.unwrap_or_default()
    };
    for _ in 1..FREE_GUESSES {
        assert_eq!(guess(&mut d, &wrong, T), "Wrong password");
    }
    assert_eq!(
        guess(&mut d, &wrong, T),
        "Wrong password. Try again in 5 seconds."
    );
    // Also for the settings.
    let settings = Request::unlock(ID, &password, InSettings);
    d.refuse(settings, T + 2.0, "Too many wrong passwords");
    let error = guess(&mut d, &password, T + 4.0);
    assert_eq!(error, "Too many wrong passwords. Try again in 1 second.");
    assert_eq!(
        guess(&mut d, &wrong, T + 5.0),
        "Wrong password. Try again in 10 seconds."
    );
    // Many guesses later, the wait stops growing.
    d.p.guesses.insert(ID.into(), (40, 0.0));
    assert_eq!(
        guess(&mut d, &wrong, T + 15.0),
        "Wrong password. Try again in 5 minutes."
    );
    // After the wait the right password works, and the count starts over.
    assert_eq!(guess(&mut d, &password, T + 315.0), "");
    assert!(d.p.guesses.is_empty());
}

#[test]
fn wrong_passwords_are_remembered() {
    let (mut d, password, wrong) = running_with_password(60);
    for _ in 0..FREE_GUESSES {
        (d.config_dirty, d.runtime_dirty) = (false, false);
        d.refuse(unlock(&wrong), T, ());
        assert!(d.runtime_dirty && !d.config_dirty);
    }
    let restart = |saved: &Persisted, now| {
        let saved = serde_json::from_str(&serde_json::to_string(saved).unwrap()).unwrap();
        Daemon::new_at(saved, "boot-2".into(), Capabilities::all("test"), now)
    };
    let mut restarted = restart(&d.p, T + 1.0);
    assert_eq!(restarted.p.format, STATE_FORMAT);
    restarted.refuse(unlock(&password), T + 1.0, "Too many wrong passwords");
    restarted.ok(unlock(password), T + 5.0);
    assert!(restarted.p.guesses.is_empty());

    // The wait is never longer than usual, such as after a clock change; what
    // belongs to deleted blocks goes away.
    d.p.guesses = [(ID, (10, T + DAY)), ("deleted", (5, T + 100.0))]
        .map(|(id, guesses)| (id.to_string(), guesses))
        .into();
    let d = Daemon::new_at(d.p, "boot-2".into(), Capabilities::all("test"), T);
    assert_eq!(
        d.p.guesses,
        [(ID.to_string(), (10, T + MAX_GUESS_WAIT))].into()
    );
}

#[test]
fn wrong_passwords_are_forgotten_with_the_password() {
    let (mut d, _, wrong) = running_with_password(10);
    d.refuse(unlock(&wrong), T, ());
    assert!(d.p.guesses.contains_key(ID));
    let now = T + 700.0;
    let password = Some("new-secret-password".into());
    let config = d.cfg().clone();
    d.ok(
        Request::UpdateBlock {
            id: ID.into(),
            config,
            password,
        },
        now,
    );
    assert!(d.p.guesses.is_empty());

    d.ok(Request::start(ID, 10), now);
    d.refuse(unlock(&wrong), now, ());
    assert!(d.p.guesses.contains_key(ID));
    d.ok(d.edit(|c| c.lock = LockKind::None), now + 700.0);
    assert!(d.p.guesses.is_empty());

    d.p.guesses.insert(ID.into(), (3, now + 710.0));
    d.ok(Request::delete(ID), now + 700.0);
    assert!(d.p.guesses.is_empty());
}

#[test]
fn a_password_counts_only_if_nothing_changed_while_checking_it() {
    let (mut d, password, _) = running_with_password(60);
    let hash = begin(&mut d, &password, T + 1.0).unwrap();
    d.p.blocks[0].password_hash = "pbkdf2$00$00".into();
    assert!(
        !d.finish_password_unlock(ID, &hash, true, InSession, T + 2.0)
            .ok
    );
    assert!(d.block(T + 2.0).locked && d.verifying.is_empty());

    let (mut d, password, _) = running_with_password(60);
    let hash = begin(&mut d, &password, T + 1.0).unwrap();
    d.ok(Request::Freeze { minutes: 5 }, T + 2.0);
    let answer = d.finish_password_unlock(ID, &hash, true, InSession, T + 3.0);
    assert!(!answer.ok && answer.error_code == Some(Locked));
    assert!(d.verifying.is_empty() && d.p.blocks[0].locked(T + 3.0, "boot-1"));
    let answer = begin(&mut d, &password, T + 4.0).unwrap_err();
    assert!(!answer.ok && answer.error_code == Some(Locked));
}

#[test]
fn strict_cannot_be_unlocked() {
    let mut d = running(LockKind::Strict, 60);
    let after_grace = T + STRICT_UNDO_GRACE + 1.0;
    d.refuse(Request::challenge(ID, InSession), after_grace, ());
    d.refuse(unlock(""), after_grace, ());
    d.ok(Request::stop(ID), T + 3601.0);
}

#[test]
fn restart_lock_ends_with_a_restart_of_the_computer() {
    let planned = make!(
        BlockConfig, ..sites(), lock: LockKind::Restart, schedule: [[0, WEEK_MINUTES]],
        schedule_enabled: true,
    );
    let mut planned = one(planned);
    planned.step(T);
    let started = running(LockKind::Restart, 60);
    assert_eq!(started.p.blocks[0].rt.lock_boot_id, "boot-1");
    for mut d in [started, planned] {
        d.refuse(Request::stop(ID), T + 1.0, ());
        // A restart of the service doesn't count.
        d = d.restarted("boot-1");
        d.step(T + 30.0);
        d.refuse(Request::stop(ID), T + 31.0, ());
        d = d.restarted("boot-2");
        d.step(T + 100.0);
        assert!(!d.p.blocks[0].locked(T + 100.0, "boot-2"));
        d.restarted("boot-2").ok(Request::stop(ID), T + 101.0);

        // Starting it by hand locks it until the next one.
        d.ok(Request::start(ID, 60), T + 101.0);
        d.refuse(Request::stop(ID), T + 102.0, ());
        d = d.restarted("boot-3");
        d.step(T + 200.0);
        d.ok(Request::stop(ID), T + 201.0);
    }
}

#[test]
fn sessions_and_settings_are_unlocked_separately() {
    let protected = make!(
        BlockConfig, ..sites(), lock: LockKind::Random, random_length: 24,
        protect_until: T + 7.0 * DAY,
    );
    let start = || {
        let mut d = one(protected.clone());
        d.ok(d.set(|s| (s.block_doh, s.https_filter) = (true, true)), T);
        d.ok(Request::start(ID, 60), T);
        d
    };
    // The session: it can be stopped, but nothing else.
    let mut d = start();
    let now = d.type_text(InSession, T + 1.0) + 1.0;
    let block = d.block(now);
    assert!(!block.session_locked && block.settings_locked && block.locked);
    d.refuse(d.edit(|c| c.websites.clear()), now, Locked);
    d.refuse(Request::delete(ID), now, Locked);
    d.refuse(
        d.set(|s| (s.block_doh, s.https_filter) = (false, false)),
        now,
        Locked,
    );
    d.ok(Request::stop(ID), now + 1.0);
    let block = d.block(now + 2.0);
    assert!(!block.active && !block.session_locked && block.settings_locked && block.protected);

    // The settings: the other way round.
    let mut d = start();
    let now = d.type_text(InSettings, T + 1.0) + 1.0;
    let block = d.block(now);
    assert!(block.session_locked && !block.settings_locked && block.locked);
    d.refuse(Request::stop(ID), now, Locked);
    d.ok(d.edit(|c| c.websites.clear()), now);
    let now = d.type_text(InSession, now + 1.0);
    d.ok(Request::stop(ID), now + 1.0);

    // A text is only for one of them, and only the newest counts.
    let mut d = start();
    let for_session = text(&mut d, T + 1.0);
    d.refuse(Request::unlock(ID, &for_session, InSettings), T + 10.0, ());
    d.ok(Request::challenge(ID, InSettings), T + 11.0);
    d.refuse(unlock(for_session), T + 20.0, ());
}

#[test]
fn unlocking_lasts_a_few_minutes() {
    assert_eq!(
        (InSession.grace_seconds(), InSettings.grace_seconds()),
        (300.0, 900.0)
    );
    assert_eq!((SESSION_UNLOCK_GRACE, UNLOCK_GRACE), (300.0, 900.0));
    let long = running(LockKind::Random, MAX_SESSION_MINUTES);
    let (always, password, _) = one_with_password(make!(
        BlockConfig, ..sites(), schedule: [[0, WEEK_MINUTES]], schedule_enabled: true,
    ));
    for (mut d, password) in [(long, None), (always, Some(password))] {
        for scope in [InSession, InSettings] {
            let locked = |d: &Daemon, now| match scope {
                InSession => d.block(now).session_locked,
                InSettings => d.block(now).settings_locked,
            };
            let unlocked = match &password {
                None => d.type_text(scope, T + 1.0),
                Some(password) => {
                    d.ok(Request::unlock(ID, password, scope), T);
                    T
                }
            };
            let end = unlocked + scope.grace_seconds();
            assert!(!locked(&d, end - 1.0) && locked(&d, end + 1.0));
            let mut later = d.restarted("boot-1");
            later.step(end + 1.0);
            assert!(locked(&later, end + 1.0));
        }
    }
}

#[test]
fn legacy_state_format_1_with_unlocked_until_loads_cleanly() {
    let old = r#"{"format": 1, "blocks": [{
        "id": "legacy1",
        "config": {
            "name": "Focus", "websites": ["reddit.com"], "lock": "random",
            "protect_until": 2000000000.0
        },
        "rt": {
            "session_start": 1700000000.0, "session_until": 1800000000.0,
            "unlocked_until": 1900000000.0
        }
    }]}"#;
    let d = Daemon::booted("boot-1", serde_json::from_str(old).unwrap());
    let block = d.block(1_750_000_000.0);
    assert!(block.session_locked && block.settings_locked && block.locked);
}

#[test]
fn cooldown_lock_flow() {
    let mut d = running(LockKind::Cooldown, 60);
    let blocks =
        |d: &mut Daemon, now| d.step(now).domains.contains("reddit.com") && d.block(now).locked;
    assert!(blocks(&mut d, T));
    d.refuse(unlock(""), T + 1.0, Locked);
    let until = d.count_down(T + 5.0);
    assert_eq!(until, T + 305.0);
    // Asking again doesn't change the time.
    assert_eq!(d.count_down(T + 100.0), until);
    assert!(blocks(&mut d, T + 200.0));
    let block = d.block(T + 200.0);
    assert_eq!(
        (block.cooldown_unlock_at, block.cooldown_claim_until),
        (until, 0.0)
    );
    d.refuse(unlock(""), T + 200.0, ());

    // It outlives a restart.
    let mut d = d.restarted("boot-1");
    assert!(blocks(&mut d, T + 250.0));
    d.refuse(unlock(""), T + 250.0, ());

    // It blocks until the user confirms.
    let now = until + 10.0;
    assert!(blocks(&mut d, now));
    let block = d.block(now);
    let claim = until + COOLDOWN_CLAIM_WINDOW;
    assert_eq!(
        (block.cooldown_unlock_at, block.cooldown_claim_until),
        (until, claim)
    );
    d.ok(unlock(""), now);
    let block = d.block(now + 1.0);
    assert!(!block.session_locked && block.settings_locked);
    d.ok(Request::stop(ID), now + 1.0);
    assert!(d.step(now + 2.0).domains.is_empty());
}

#[test]
fn a_countdown_can_be_canceled_missed_and_not_skipped() {
    let mut d = running(LockKind::Cooldown, 120);
    d.count_down(T + 1.0);
    d.ok(Request::cancel_cooldown(ID), T + 10.0);
    assert_eq!(d.block(T + 10.0).cooldown_unlock_at, 0.0);
    d.refuse(unlock(""), T + 400.0, ());

    let missed = d.count_down(T + 500.0) + COOLDOWN_CLAIM_WINDOW + 1.0;
    assert!(d.step(missed).domains.contains("reddit.com"));
    assert!(d.block(missed).locked);
    d.refuse(unlock(""), missed, ());

    // Moving the clock doesn't help.
    let until = d.count_down(missed + 10.0);
    let jumped = missed + 10.0 + 3600.0;
    d.tick(jumped, 3600.0, 1.0);
    assert!(d.rt().cooldown_unlock_at > jumped.max(until + 3500.0));
    d.refuse(unlock(""), jumped + 1.0, ());
}

#[test]
fn events_tell_when_a_countdown_is_over_or_missed() {
    let mut d = running(LockKind::Cooldown, 60);
    let events = |d: &Daemon| (d.count("cooldown_ready"), d.count("cooldown_expired"));
    let until = d.count_down(T + 10.0);
    assert_eq!(until, T + 310.0);
    d.step(until - 1.0);
    assert_eq!(events(&d), (0, 0));
    d.step(until);
    d.tick(until + 10.0, 10.0, 10.0);
    // Not again when the clock changes.
    d.tick(until + 70.0, 60.0, 1.0);
    assert_eq!(events(&d), (1, 0));
    let ready = d.event("cooldown_ready");
    assert!(ready.title.contains("ready to unlock") && ready.body.contains("claim window"));
    assert!(d.announced_cooldowns.contains_key(ID));

    let mut d = running(LockKind::Cooldown, 60);
    let until = d.count_down(T + 10.0);
    d.step(until);
    let missed = until + COOLDOWN_CLAIM_WINDOW;
    d.step(missed);
    d.tick(missed + 10.0, 10.0, 10.0);
    assert_eq!(events(&d), (1, 1));
    let expired = d.event("cooldown_expired");
    assert!(expired.title.contains("expired") && expired.body.contains("stayed locked"));
    assert!(d.rt().cooldown_unlock_at == 0.0 && d.announced_cooldowns.is_empty());
    assert!(d.block(missed + 10.0).session_locked);
    let again = d.count_down(missed + 20.0);
    d.step(again);
    assert_eq!(events(&d), (2, 1));

    // Canceling and unlocking isn't missing it, nor is the end of the block.
    for answer in [Request::cancel_cooldown(ID), unlock("")] {
        let mut d = running(LockKind::Cooldown, 60);
        let until = d.count_down(T + 1.0);
        d.step(until);
        assert!(d.announced_cooldowns.contains_key(ID));
        d.ok(answer, until + 5.0);
        assert!(d.announced_cooldowns.is_empty());
        d.step(until + COOLDOWN_CLAIM_WINDOW + 10.0);
        assert_eq!(events(&d), (1, 0));
    }
    let mut d = running(LockKind::Cooldown, 7);
    let until = d.count_down(T + 1.0);
    d.step(until);
    d.step(T + 425.0);
    assert!(d.rt().cooldown_unlock_at == 0.0 && d.announced_cooldowns.is_empty());
    assert_eq!(events(&d), (1, 0));
}

#[test]
fn the_time_to_confirm_can_be_extended_a_few_times() {
    const MAX: u32 = COOLDOWN_CLAIM_MAX_EXTENSIONS;
    let mut d = running(LockKind::Cooldown, 300);
    let extend = || Request::extend_cooldown(ID);
    d.refuse(extend(), T + 5.0, Locked);
    let ready = d.count_down(T + 10.0);
    assert_eq!(countdown(&mut d), (ready, ready, 0));
    d.refuse(extend(), ready - 10.0, Locked);
    assert_eq!(countdown(&mut d), (ready, ready, 0));

    d.step(ready);
    let mut now = ready;
    for i in 1..=MAX {
        now += 240.0;
        d.runtime_dirty = false;
        d.ok(extend(), now);
        assert!(d.runtime_dirty);
        assert_eq!(countdown(&mut d), (now, ready, i));
        assert_eq!(d.announced_cooldowns.get(ID), Some(&(now.round() as i64)));
        let block = d.block(now);
        assert!(block.session_locked);
        assert_eq!(block.cooldown_claim_until, now + COOLDOWN_CLAIM_WINDOW);
        assert_eq!(block.cooldown_can_extend, i < MAX);
        d.step(now + 1.0);
        assert_eq!(d.count("cooldown_ready"), 1);
    }
    d.runtime_dirty = false;
    d.refuse(extend(), now + 10.0, Locked);
    assert!(!d.runtime_dirty);
    assert_eq!(countdown(&mut d), (now, ready, MAX));
    let block = d.block(now + 10.0);
    assert_eq!(block.cooldown_claim_until, now + COOLDOWN_CLAIM_WINDOW);
    assert!(!block.cooldown_can_extend);
    let last = now + COOLDOWN_CLAIM_WINDOW - 5.0;
    d.ok(unlock(""), last);
    assert!(!d.block(last).session_locked);
    assert_eq!(countdown(&mut d), (0.0, 0.0, 0));

    // It also ends after a while when it was extended less often.
    let mut d = running(LockKind::Cooldown, 300);
    let limit = d.count_down(T + 10.0) + COOLDOWN_CLAIM_MAX_LIFETIME;
    d.rt().cooldown_unlock_at = limit - 30.0;
    d.rt().cooldown_unlock_extensions = 2;
    assert!(d.block(limit - 1.0).cooldown_can_extend && !d.block(limit).cooldown_can_extend);
    d.refuse(extend(), limit, Locked);
    assert_eq!(d.rt().cooldown_unlock_at, limit - 30.0);
    d.ok(unlock(""), limit + 1.0);

    // Not after it was missed.
    let mut d = running(LockKind::Cooldown, 300);
    let ready = d.count_down(T + 10.0);
    d.step(ready);
    d.refuse(extend(), ready + COOLDOWN_CLAIM_WINDOW, Locked);
    assert!(d.rt().cooldown_unlock_at == 0.0 && d.announced_cooldowns.is_empty());

    for lock in [LockKind::None, LockKind::Strict, LockKind::Random] {
        one(make!(BlockConfig, ..sites(), lock: lock)).refuse(extend(), T + 1.0, Locked);
    }
}

#[test]
fn countdowns_of_older_versions_can_be_extended() {
    let mut d = running(LockKind::Cooldown, 300);
    let ready = T + 300.0;
    *d.rt() = serde_json::from_value(serde_json::json!({
        "session_start": T, "session_until": T + 14400.0, "cooldown_unlock_at": ready,
    }))
    .unwrap();
    assert_eq!(countdown(&mut d), (ready, 0.0, 0));
    assert!(d.block(ready + 10.0).cooldown_can_extend);
    let mut now = ready;
    for i in 1..=COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        d.ok(Request::extend_cooldown(ID), now);
        assert_eq!(countdown(&mut d), (now, ready, i));
    }
    d.refuse(Request::extend_cooldown(ID), now + 10.0, Locked);
}

#[test]
fn a_freeze_ends_countdowns() {
    let mut d = running(LockKind::Cooldown, 180);
    let ready = d.count_down(T + 10.0);
    d.step(ready);
    assert!(d.announced_cooldowns.contains_key(ID));
    d.ok(Request::extend_cooldown(ID), ready + 60.0);
    assert_eq!(d.rt().cooldown_unlock_extensions, 1);

    let frozen = ready + 70.0;
    d.ok(Request::Freeze { minutes: 2 }, frozen);
    assert_eq!(countdown(&mut d), (0.0, 0.0, 0));
    assert!(d.announced_cooldowns.is_empty());
    d.refuse(Request::extend_cooldown(ID), frozen + 10.0, Locked);
    // The countdown would still be over, but it starts anew.
    let after = frozen + 125.0;
    d.refuse(unlock(""), after, Locked);

    // The same for a planned freeze.
    let start = after + 420.0;
    let minute = deepwork_core::model::minute_of_week(start) as u32;
    let plan = |s: &mut Settings| {
        s.freeze_schedule = vec![[minute, (minute + 3) % WEEK_MINUTES]];
        s.freeze_schedule_enabled = true;
    };
    d.ok(d.set(plan), after + 1.0);
    let ready = d.count_down(after + 10.0);
    d.step(ready + 10.0);
    assert!(d.announced_cooldowns.contains_key(ID) && d.rt().cooldown_unlock_at > 0.0);
    d.step(start + 30.0);
    assert_eq!(countdown(&mut d), (0.0, 0.0, 0));
    assert!(d.announced_cooldowns.is_empty());
    d.refuse(unlock(""), start + 240.0, Locked);
}

#[test]
fn an_extended_countdown_moves_with_the_clock() {
    let mut d = running(LockKind::Cooldown, 240);
    let ready = d.count_down(T + 10.0);
    let extended = ready + 60.0;
    d.ok(Request::extend_cooldown(ID), extended);
    assert_eq!(countdown(&mut d), (extended, ready, 1));

    let mut now = extended;
    let mut moved = 0.0;
    for skew in [7200.0, -3600.0] {
        now = d.jump(now, skew);
        moved += skew;
        let (until, first, extensions) = countdown(&mut d);
        near(until, extended + moved);
        near(first, ready + moved);
        assert_eq!(extensions, 1);
    }
    for _ in 1..COOLDOWN_CLAIM_MAX_EXTENSIONS {
        now += 120.0;
        d.ok(Request::extend_cooldown(ID), now);
    }
    d.refuse(Request::extend_cooldown(ID), now + 10.0, Locked);
}

#[test]
fn strict_blocks_tell_the_most_important_reason() {
    let refusal = |config: BlockConfig, used: f64| {
        let mut d = one(config);
        d.rt().usage_used.insert(today_key(START - 300.0), used);
        let error = d.refuse(Request::challenge(ID, InSettings), START - 300.0, Locked);
        error
            .strip_prefix("This block is strict")
            .unwrap()
            .to_string()
    };
    let soon = weekly(LockKind::Strict);
    let metered = with_lock(limited(sites(), 30), LockKind::Strict);
    let protected = make!(BlockConfig, ..metered.clone(), protect_until: START + 3600.0);
    let until = format_time(START + 3600.0);
    let expected = format!(". Its settings stay protected until {until}.");
    assert_eq!(refusal(protected, 60.0), expected);
    let expected = ". Its settings stay locked until its usage limit starts over.";
    assert_eq!(refusal(metered, 60.0), expected);
    let expected = format!(
        " and starts soon (at {}). It can't be skipped, paused, or weakened once committed.",
        format_time(START)
    );
    assert_eq!(refusal(soon, 0.0), expected);
    let mut d = running(LockKind::Strict, 60);
    let expected = "This block is strict. It ends when the time is up.";
    assert_eq!(
        d.refuse(Request::challenge(ID, InSession), T + 90.0, Locked),
        expected
    );
}
