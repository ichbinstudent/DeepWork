use deepwork_core::model::{BlockConfig, LockKind, MAX_SESSION_MINUTES};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::until::{LocalDateTimeTarget, default_until_target};

use super::confirm::describe_session_lock;
use super::single_block::{LaterEndSpec, LaterWindowErrorTarget, resolve_later_window};

fn make_block(id: &str, name: &str, lock: LockKind) -> BlockStatus {
    BlockStatus {
        id: id.into(),
        config: BlockConfig {
            name: name.into(),
            lock,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn resolve_later_window_accepts_future_start_with_duration_and_end_target() {
    let now = 1_800_000_000.0;
    let start_target = default_until_target(now, 60, None);
    let expected_start = start_target.resolve().expect("valid future start");

    let (start_ts, end_ts) =
        resolve_later_window(now, start_target, LaterEndSpec::DurationMinutes(45))
            .expect("valid duration window");
    assert_eq!(start_ts, expected_start);
    assert_eq!(end_ts, expected_start + 45.0 * 60.0);

    let end_target = default_until_target(expected_start, 90, None);
    let expected_end = end_target.resolve().expect("valid end target");
    let (start_ts, end_ts) =
        resolve_later_window(now, start_target, LaterEndSpec::EndTarget(end_target))
            .expect("valid end-time window");
    assert_eq!(start_ts, expected_start);
    assert_eq!(end_ts, expected_end);
}

#[test]
fn resolve_later_window_rejects_invalid_and_past_start_times() {
    let now = 1_800_000_000.0;

    // Invalid calendar date (Feb 30) targets Start.
    let invalid_start = LocalDateTimeTarget {
        year: 2027,
        month: 2,
        day: 30,
        hour: 10,
        minute: 0,
    };
    let err = resolve_later_window(now, invalid_start, LaterEndSpec::DurationMinutes(30))
        .expect_err("invalid date should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::Start);

    // Start in the past targets Start.
    let past_start = default_until_target(now - 7200.0, 1, None);
    let err = resolve_later_window(now, past_start, LaterEndSpec::DurationMinutes(30))
        .expect_err("past start should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::Start);
    assert_eq!(err.message, "Choose a start time in the future");

    // Start equal to now targets Start.
    let future_start = default_until_target(now, 60, None);
    let exact_ts = future_start.resolve().expect("resolvable");
    let err = resolve_later_window(exact_ts, future_start, LaterEndSpec::DurationMinutes(30))
        .expect_err("start equal to now should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::Start);
    assert_eq!(err.message, "Choose a start time in the future");
}

#[test]
fn resolve_later_window_rejects_out_of_range_duration_and_invalid_end_targets() {
    let now = 1_800_000_000.0;
    let start_target = default_until_target(now, 60, None);
    let start_ts = start_target.resolve().expect("valid start");

    // Zero duration -> Start error.
    let err = resolve_later_window(now, start_target, LaterEndSpec::DurationMinutes(0))
        .expect_err("zero duration should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::Start);
    assert_eq!(err.message, "Pick a duration between 1 minute and 30 days");

    // Exceeds MAX_SESSION_MINUTES -> Start error.
    let err = resolve_later_window(
        now,
        start_target,
        LaterEndSpec::DurationMinutes(MAX_SESSION_MINUTES + 1),
    )
    .expect_err("over-limit duration should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::Start);
    assert_eq!(err.message, "Pick a duration between 1 minute and 30 days");

    // Invalid calendar date on end target -> End error.
    let invalid_end = LocalDateTimeTarget {
        year: 2027,
        month: 2,
        day: 30,
        hour: 12,
        minute: 0,
    };
    let err = resolve_later_window(now, start_target, LaterEndSpec::EndTarget(invalid_end))
        .expect_err("invalid end date should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::End);

    // End target equal to start target -> End error.
    let err = resolve_later_window(now, start_target, LaterEndSpec::EndTarget(start_target))
        .expect_err("end equal to start should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::End);

    // End target more than 30 days after start -> End error.
    let too_far = default_until_target(
        start_ts + (MAX_SESSION_MINUTES as f64 + 120.0) * 60.0,
        1,
        None,
    );
    let err = resolve_later_window(now, start_target, LaterEndSpec::EndTarget(too_far))
        .expect_err("end beyond 30 days should fail");
    assert_eq!(err.target, LaterWindowErrorTarget::End);
}

#[test]
fn describe_session_lock_selects_expected_summary_and_precedence() {
    let unlocked = make_block("u1", "Social", LockKind::None);
    let random = make_block("r1", "News", LockKind::Random);
    let password = make_block("p1", "Mail", LockKind::Password);
    let strict = make_block("s1", "Video & Clips", LockKind::Strict);
    let hardcore = make_block("h1", "Games <All>", LockKind::Hardcore);

    let empty = describe_session_lock(&[]);
    assert_eq!(empty.title, "No blocks selected");
    assert_eq!(empty.icon_name, "changes-allow-symbolic");

    let none_only = describe_session_lock(&[&unlocked]);
    assert_eq!(none_only.title, "No lock");
    assert_eq!(none_only.icon_name, "changes-allow-symbolic");

    let one_other = describe_session_lock(&[&unlocked, &random]);
    assert_eq!(one_other.title, "Includes locked blocks");
    assert_eq!(one_other.icon_name, "changes-prevent-symbolic");
    assert!(one_other.subtitle.contains("1 selected block will require"));

    let two_other = describe_session_lock(&[&random, &password]);
    assert_eq!(two_other.title, "Includes locked blocks");
    assert!(
        two_other
            .subtitle
            .contains("2 selected blocks will require")
    );

    let strict_sel = describe_session_lock(&[&unlocked, &random, &strict]);
    assert_eq!(strict_sel.title, "Includes Strict lock");
    assert_eq!(strict_sel.icon_name, "changes-prevent-symbolic");
    assert!(strict_sel.subtitle.contains("Video &amp; Clips"));

    let hardcore_sel = describe_session_lock(&[&unlocked, &strict, &hardcore]);
    assert_eq!(hardcore_sel.title, "Includes Hardcore lock");
    assert_eq!(hardcore_sel.icon_name, "changes-prevent-symbolic");
    assert!(hardcore_sel.subtitle.contains("Games &lt;All&gt;"));
    assert!(!hardcore_sel.subtitle.contains("Video"));
}
