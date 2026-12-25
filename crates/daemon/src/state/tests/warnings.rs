use super::*;

const STARTS: &str = "Social starts soon: Starting in";
const RESUMES: &str = "Social resumes soon: Break ends in";
const FREEZES: &str = "Freeze starts soon: Screen locks in";
const FIVE: &str = " 5 minutes. Save your work.";
const ONE: &str = " 1 minute. Save your work.";

/// The warnings since the last call.
fn said(d: &mut Daemon) -> String {
    let warnings = d
        .events
        .drain(..)
        .filter(|event| event.kind.ends_with("_warning"));
    let texts = warnings.map(|event| {
        // Only a warning for a block names it.
        let id = (event.kind == "block_warning").then_some(ID);
        assert_eq!(event.block_id.as_deref(), id);
        format!("{}: {}", event.title, event.body)
    });
    texts.collect::<Vec<_>>().join("\n")
}

/// Ticks at these times after `start`; each says this about `what`.
#[track_caller]
fn check(d: &mut Daemon, start: f64, what: &str, steps: &[(f64, &str)]) {
    for (after, minutes) in steps {
        d.step(start + after);
        let expected = match *minutes {
            "" => String::new(),
            minutes => format!("{what}{minutes}"),
        };
        assert_eq!(said(d), expected, "after {after} s");
    }
}

/// Each lead time is announced once, before `start + end`.
#[track_caller]
fn check_end(d: &mut Daemon, start: f64, what: &str, end: f64) {
    let steps = [
        (end - 300.0, FIVE),
        (end - 299.0, ""),
        (end - 250.0, ""),
        (end - 60.0, ONE),
        (end - 59.0, ""),
        (end, ""),
    ];
    check(d, start, what, &steps);
}

fn frozen_weekly() -> Daemon {
    let mut d = Daemon::fresh();
    let freeze = d.set(|s| {
        s.freeze_schedule = weekly(LockKind::None).schedule;
        s.freeze_schedule_enabled = true;
    });
    d.ok(freeze, START - 600.0);
    d
}

#[test]
fn planned_starts_are_announced() {
    let mut d = one(weekly(LockKind::None));
    // One without anything to block isn't.
    let empty = make!(BlockConfig, ..weekly(LockKind::None), name: "Empty", websites: vec![]);
    d.ok(Request::create(empty), START - 600.0);
    check(&mut d, START, STARTS, &[(-600.0, "")]);
    check_end(&mut d, START, STARTS, 0.0);
    assert!(d.block(START).enforcing);

    // One that is skipped neither.
    let mut d = one(weekly(LockKind::None));
    d.rt().skip_until = START + 3600.0;
    check(&mut d, START, STARTS, &[(-300.0, ""), (-60.0, "")]);

    let mut d = frozen_weekly();
    check(&mut d, START, FREEZES, &[(-600.0, "")]);
    check_end(&mut d, START, FREEZES, 0.0);
    assert!(d.step(START).frozen);
}

#[test]
fn ends_of_breaks_are_announced() {
    // Focus lasts 25 minutes and the break 10.
    let mut d = one(make!(BlockConfig, ..sites(), break_every: 25, break_length: 10));
    d.ok(Request::start(ID, 60), T);
    check(&mut d, T, RESUMES, &[(100.0, ""), (1500.0, "")]);
    check_end(&mut d, T, RESUMES, 2100.0);
    assert!(d.block(T + 2100.0).enforcing);

    // The second break is a long one: from minute 55 to 70.
    let mut d = one(make!(
        BlockConfig, ..sites(), break_every: 25, break_length: 5, long_break_length: 15,
        long_break_every: 2,
    ));
    d.ok(Request::start(ID, 120), T);
    let minutes = [(58.0 * 60.0, ""), (65.0 * 60.0, FIVE), (69.0 * 60.0, ONE)];
    check(&mut d, T, RESUMES, &minutes);

    let mut d = one(make!(BlockConfig, ..sites(), allowance_minutes: 30));
    d.ok(Request::start(ID, 60), T);
    d.ok(Request::take_break(ID, 10), T + 10.0);
    check_end(&mut d, T, RESUMES, 610.0);
    // One of 2 minutes has no 5 minutes left.
    d.ok(Request::take_break(ID, 2), T + 620.0);
    check(&mut d, T, RESUMES, &[(631.0, ""), (690.0, ONE)]);
}

#[test]
fn lead_times_can_change_while_locked() {
    let mut d = one(with_lock(sites(), LockKind::Strict));
    d.ok(Request::start(ID, 30), T);
    let now = T + STRICT_UNDO_GRACE + 1.0;
    d.step(now);
    assert!(d.block(now).locked);
    for (minutes, saved) in [(vec![2, 10, 2], vec![10, 2]), (vec![], vec![])] {
        d.ok(d.set(|s| s.warning_minutes = minutes), now);
        assert_eq!(d.status(now).settings.warning_minutes, saved);
    }
    for bad in [vec![0], vec![61], vec![1, 2, 3, 4, 5, 6]] {
        d.refuse(d.set(|s| s.warning_minutes = bad), now, InvalidInput);
    }

    // Older data has none.
    let old = r#"{"format":1,"blocks":[],"frozen_until":0.0,"stats":{},"settings":{"block_doh":true,"https_filter":false}}"#;
    let old: Persisted = serde_json::from_str(old).unwrap();
    assert_eq!(old.format, STATE_FORMAT);
    assert_eq!(old.settings.warning_minutes, [5, 1]);
}

#[test]
fn clock_jumps_neither_repeat_nor_cause_warnings() {
    // An hour's jump moves the end of the break.
    let mut d = one(make!(BlockConfig, ..sites(), allowance_minutes: 30));
    d.ok(Request::start(ID, 60), T);
    d.ok(Request::take_break(ID, 10), T + 10.0);
    check(&mut d, T, RESUMES, &[(310.0, FIVE)]);
    d.tick(T + 3910.0, 3600.0, 1.0);
    assert_eq!(said(&mut d), "");
    check(&mut d, T, RESUMES, &[(3911.0, "")]);
    let end = d.rt().pause_until - T;
    check(&mut d, T, RESUMES, &[(end - 60.0, ONE)]);

    // Jumping to 270 seconds before a start says nothing, a minute before does.
    for (mut d, what) in [
        (one(weekly(LockKind::None)), STARTS),
        (frozen_weekly(), FREEZES),
    ] {
        check(&mut d, START, what, &[(-600.0, "")]);
        d.tick(START - 270.0, 330.0, 1.0);
        assert_eq!(said(&mut d), "");
        check(&mut d, START, what, &[(-269.0, ""), (-60.0, ONE)]);
    }
}

/// During the last break of a window, the next window is announced instead,
/// unless the break covers its start.
#[test]
fn breaks_past_the_end_of_a_window() {
    let minute = deepwork_core::model::minute_of_week(START) as u32;
    let schedule = vec![[minute, minute + 10], [minute + 13, minute + 43]];
    for (minutes, says) in [(5, FIVE), (10, "")] {
        let mut d = one(make!(
            BlockConfig, ..weekly(LockKind::Random), schedule: schedule.clone(),
            allowance_minutes: 30,
        ));
        d.step(START + 420.0);
        d.ok(Request::take_break(ID, minutes), START + 420.0);
        check(&mut d, START, STARTS, &[(480.0, says)]);
    }
}
