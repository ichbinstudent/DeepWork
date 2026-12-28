//! Whole commands, with a service that isn't real.

use std::io::{ErrorKind, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use deepwork_core::model::{ExitCooldownAction, Settings};
use deepwork_core::protocol::{
    Capabilities, ErrorCode, ExportBundle, ImportReport, Request, Response,
};
use deepwork_core::testing::{MockDaemon, temp_dir};

use super::*;

struct Service {
    daemon: MockDaemon,
    status: Arc<Mutex<Status>>,
    requests: Arc<Mutex<String>>,
}

impl Service {
    /// It has this status, and `answer` says what a request changes.
    fn new(
        status: Status,
        mut answer: impl FnMut(&mut Status, Request) -> Response + Send + 'static,
    ) -> Self {
        let status = Arc::new(Mutex::new(status));
        let requests = Arc::new(Mutex::new(String::new()));
        let (status_bg, requests_bg) = (status.clone(), requests.clone());
        let daemon = MockDaemon::start(move |request| {
            let mut status = status_bg.lock().unwrap();
            if let Request::Status { .. } = request {
                return Response::ok(&*status);
            }
            let json = serde_json::to_string(&request).unwrap();
            // Settings, blocks and lists are too long.
            let short = json
                .split_once(":{")
                .map(|(start, _)| start.to_string() + ":…");
            *requests_bg.lock().unwrap() += &format!("> {}\n", short.unwrap_or(json));
            answer(&mut status, request)
        });
        Self {
            daemon,
            status,
            requests,
        }
    }

    /// It has these blocks and agrees to everything.
    fn with(blocks: impl Into<Vec<BlockStatus>>) -> Self {
        Self::new(
            make!(Status, blocks: blocks.into()),
            |_, _| Response::ok(()),
        )
    }

    /// It has this block, but refuses everything.
    fn refusing(block: BlockStatus, code: ErrorCode) -> Self {
        let status = make!(Status, blocks: [block]);
        Self::new(status, move |_, _| Response::refusal(code, "Not now."))
    }

    fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap()
    }

    /// The first block.
    fn change(&self, change: impl FnOnce(&mut BlockStatus)) {
        change(&mut self.status().blocks[0]);
    }

    fn run(&self, typed: Option<&str>, args: &str) -> (i32, String) {
        let args: Vec<&str> = args.split(' ').collect();
        run_typing(self.daemon.client(), typed, &args)
    }

    /// Runs the commands in a text like this, and compares it with what they
    /// say, request from the service, and exit with:
    ///
    /// ```text
    /// $ stop Work
    /// Stopped “Work”
    /// > {"cmd":"stop_block","id":"b1"}
    /// $ freeze skip < no
    /// Cancelled.
    /// Skip the next upcoming scheduled freeze? [y/N]
    /// $ stop Social
    /// deepworkctl: no such block “Social”
    /// exit 1
    /// ```
    fn check(&self, expected: &str) {
        let mut actual = String::new();
        for command in expected.lines().filter_map(|line| line.strip_prefix("$ ")) {
            let (args, typed) = match command.split_once(" < ") {
                Some((args, typed)) => (args, Some(typed)),
                None => (command, None),
            };
            let (code, text) = self.run(typed, args);
            actual += &format!("$ {command}\n");
            for line in text.lines() {
                actual += &format!("{}\n", line.trim_end());
            }
            actual += &std::mem::take(&mut *self.requests.lock().unwrap());
            if code != 0 {
                actual += &format!("exit {code}\n");
            }
        }
        assert_eq!(actual, expected.trim_start());
    }
}

fn active(id: &str, name: &str) -> BlockStatus {
    let mut b = block(id, name);
    super::active(&mut b);
    b
}

fn with_lock(lock: LockKind) -> BlockStatus {
    let mut b = active("b1", "Deep");
    b.config_mut().lock = lock;
    b
}

#[test]
fn commands_send_requests() {
    let mut social = active("b1", "Social");
    social.upcoming_sessions = vec![[NOW + 7200.0, NOW + 7260.0]];
    let service = Service::with([social, block("b2", "Work")]);
    service.check(
        r#"
$ stop social
Stopped “Social”
> {"cmd":"stop_block","id":"b1"}
$ stop Work
“Work” isn't on
$ stop x
deepworkctl: no such block “x”
exit 1
$ delete b2
Deleted “Work”
> {"cmd":"delete_block","id":"b2"}
$ start Work 25
Started “Work” for 25 min
> {"cmd":"start_block","id":"b2","minutes":25}
$ start Work --until 14:30
Started “Work” for 30 min
> {"cmd":"start_block","id":"b2","minutes":30}
$ start Social 10
“Social” is already active (30 min left; unchanged)
> {"cmd":"start_block","id":"b1","minutes":10}
$ start Social --until 14:20
deepworkctl: Choose a time after 14:30
exit 1
$ start Work --at=15:00 90
Scheduled “Work” for 1 h 30 min (from 15:00 to 16:30)
> {"cmd":"schedule_session","id":"b2","start_ts":1781535600.0,"end_ts":1781541000.0}
$ cancel-scheduled Work
deepworkctl: “Work” has no upcoming scheduled sessions
exit 1
$ cancel-scheduled Work -y --at 15:00
Cancelled scheduled session for “Work” at 15:00
> {"cmd":"cancel_scheduled_session","id":"b2","start_ts":1781535600.0}
$ cancel-scheduled Social --yes
Cancelled scheduled session for “Social” at 16:00
> {"cmd":"cancel_scheduled_session","id":"b1","start_ts":1781539200.0}
$ pause-schedule Work 2h
Paused schedule for “Work” until 16:00
> {"cmd":"pause_schedule","id":"b2","until":1781539200.0}
$ pause-schedule Work 2026-07-10 09:00
Paused schedule for “Work” until 10 Jul 09:00
> {"cmd":"pause_schedule","id":"b2","until":1783674000.0}
$ skip-next Social
Skipped next scheduled window for “Social”
> {"cmd":"skip_next_schedule","id":"b1"}
$ resume-schedule Work
Resumed schedule for “Work”
> {"cmd":"resume_schedule","id":"b2"}
$ cancel-unlock Work
Cancelled pending cooldown unlock for “Work”
> {"cmd":"cancel_cooldown_unlock","id":"b2"}
$ dismiss-recovery
Dismissed state recovery warning.
> {"cmd":"dismiss_state_recovery"}
"#,
    );
    service.status().blocks[1].schedule_paused_until = NOW + 3600.0;
    service.status().blocks[1].next_weekly_start = Some(NOW + 86400.0);
    service.check(
        r#"
$ skip-next Work
Skipped next scheduled window for “Work” (paused until 15:00, next at Tue 14:00)
> {"cmd":"skip_next_schedule","id":"b2"}
"#,
    );
}

#[test]
fn refused_requests_say_what_helps() {
    let mut waiting = active("b1", "Work");
    waiting.exit_cooldown_until = NOW + 300.0;
    waiting.upcoming_sessions = vec![[NOW + 3600.0, NOW + 7200.0]];
    let service = Service::refusing(waiting, ErrorCode::Cooldown);
    for (args, again) in [
        ("stop b1", ""),
        ("delete Work", ""),
        ("break b1 5", ""),
        ("cancel-scheduled b1 -y", "cancel-scheduled b1 --yes"),
        (
            "cancel-scheduled b1 --yes --at=14:30",
            "cancel-scheduled b1 --at 14:30 --yes",
        ),
        ("pause-schedule b1 2099-01-01 14:00", ""),
        ("skip-next b1", ""),
    ] {
        let again = if again.is_empty() { args } else { again };
        let expected = format!(
            "deepworkctl: Not now.\nExit ready at 14:05 (5 min remaining). \
             Run `deepworkctl {again}` again then to confirm."
        );
        assert_eq!(service.run(None, args), (1, expected));
    }

    let refused = (1, "deepworkctl: Not now.".to_string());
    let hint = "\nRun `deepworkctl unlock Deep settings` first, then try again.";
    for (lock, hint) in [
        (LockKind::Random, hint),
        (LockKind::Password, hint),
        (LockKind::Cooldown, hint),
        // There is no way to unlock these.
        (LockKind::Strict, ""),
        (LockKind::Hardcore, ""),
    ] {
        let service = Service::refusing(with_lock(lock), ErrorCode::Locked);
        let with_hint = (1, refused.1.clone() + hint);
        assert_eq!(service.run(None, "skip-next Deep"), with_hint);
        assert_eq!(service.run(None, "pause-schedule Deep 2h"), with_hint);
        assert_eq!(service.run(None, "stop Deep"), refused);
    }
}

#[test]
fn questions_before_something_happens() {
    let service = Service::with([block("b1", "Work")]);
    service.change(|b| b.upcoming_sessions = vec![[NOW + 3600.0, NOW + 7200.0]]);
    service.check(
        r#"
$ freeze 90
deepworkctl: refusing to freeze without a terminal; pass --yes to confirm
exit 1
$ freeze --until 15:30 < no
Cancelled.
Freeze this computer for 1 h 30 min (until 15:30)? It will stay locked until the timer ends. [y/N]
$ freeze -y 90
Freezing for 1 h 30 min (until 15:30)
> {"cmd":"freeze","minutes":90}
$ freeze disable
deepworkctl: refusing to disable the freeze schedule without a terminal; pass --yes to confirm
exit 1
$ freeze disable < n
Cancelled.
Disable the recurring freeze schedule? [y/N]
$ freeze clear
deepworkctl: refusing to clear the freeze schedule without a terminal; pass --yes to confirm
exit 1
$ freeze clear < n
Cancelled.
Clear and disable the recurring freeze schedule? [y/N]
$ freeze skip
deepworkctl: refusing to skip the next freeze without a terminal; pass --yes to confirm
exit 1
$ freeze skip < n
Cancelled.
Skip the next upcoming scheduled freeze? [y/N]
$ cancel-scheduled Work
deepworkctl: refusing to cancel a scheduled session without a terminal; pass --yes to confirm
exit 1
$ cancel-scheduled Work < n
Cancelled.
Cancel scheduled session for “Work” at 15:00? [y/N]
$ cancel-scheduled Work < y
Cancelled scheduled session for “Work” at 15:00
Cancel scheduled session for “Work” at 15:00? [y/N]
> {"cmd":"cancel_scheduled_session","id":"b1","start_ts":1781535600.0}
"#,
    );
    let mut strict = with_lock(LockKind::Strict);
    strict.active = false;
    let strict = Service::with([strict]);
    for (reply, agrees) in [
        ("y\n", true),
        ("YES\r\n", true),
        ("  Yes \n", true),
        ("n\n", false),
        ("\n", false),
        ("nope\n", false),
        ("", false),
    ] {
        service.run(Some(reply), "freeze 15");
        let requests = std::mem::take(&mut *service.requests.lock().unwrap());
        assert_eq!(!requests.is_empty(), agrees, "{reply:?}");
        for args in ["start Deep 15", "start Deep --at 15:00 15"] {
            assert_eq!(strict.run(Some(reply), args).0 == 0, agrees, "{reply:?}");
        }
    }
}

#[test]
fn strict_blocks_ask_before_they_start() {
    let service = Service::with([with_lock(LockKind::Strict)]);
    service.change(|b| b.active = false);
    let rule = "Lock rule: No way out until the time is up.";
    let expected = r#"
$ start Deep 60 < no
Starting Strict block “Deep” for 1 h (unlocks at 15:00).
RULE
You will have a 60-second undo grace window to stop it before the lock arms.
Confirm start? [y/N]: Cancelled.
exit 1
$ start Deep --at 15:00 60
Scheduling Strict block “Deep” for 1 h (from 15:00 to 16:00).
RULE
Confirm schedule? [y/N]: Cancelled.
exit 1
$ start Deep 60 --yes
Started “Deep” for 1 h
> {"cmd":"start_block","id":"b1","minutes":60}
"#;
    service.check(&expected.replace("RULE", rule));
    service.change(|b| b.active = true);
    let expected = r#"
$ start Deep 60
Starting Strict block “Deep” for 1 h (unlocks at 15:00).
RULE
Confirm start? [y/N]: Cancelled.
exit 1
"#;
    service.check(&expected.replace("RULE", rule));
}

#[test]
fn starting_warns_about_browsers_and_websites() {
    let status = make!(Status, blocks: [block("b1", "Focus")]);
    let service = Service::new(status, |status, _| {
        status.blocks[0].active = true;
        status.browser_policies.firefox_restart_required = true;
        status.net.error = Some("firewall down".into());
        Response::ok(())
    });
    service.check(
        r#"
$ start Focus 30
Started “Focus” for 30 min
Warning: Restart Firefox to apply the updated website block.
Warning: Website protection error: firewall down
> {"cmd":"start_block","id":"b1","minutes":30}
"#,
    );
}

#[test]
fn breaks() {
    let mut social = active("b1", "Social");
    (social.config_mut().allowance_minutes, social.allowance_left) = (15, 600.0);
    let status = make!(Status, now: NOW, blocks: [social]);
    let service = Service::new(status, |status, request| {
        let b = &mut status.blocks[0];
        match request {
            Request::TakeBreak { minutes, .. } => {
                let granted = (minutes as f64 * 60.0).min(b.allowance_left);
                (b.on_break, b.paused, b.pause_until) = (true, true, NOW + granted);
                b.allowance_left -= granted;
            }
            _ => (b.on_break, b.paused, b.allowance_left) = (false, false, 480.0),
        }
        Response::ok(())
    });
    service.check(
        r#"
$ end-break Social
deepworkctl: “Social” is not on a manual break
exit 1
$ break Social 4
Taking a 4 min break from “Social” (6 min left today)
> {"cmd":"take_break","id":"b1","minutes":4}
$ end-break Social
Ended break for “Social” (8 min left today)
> {"cmd":"end_break","id":"b1"}
$ break Social 15
Taking a 8 min break from “Social” (0 s left today)
> {"cmd":"take_break","id":"b1","minutes":15}
"#,
    );
    service.change(|b| b.paused = false);
    service.check(
        "
$ end-break Social
deepworkctl: “Social” is on a pomodoro break, not a manual break
exit 1
",
    );
    // Without news of the break, or a limit per day.
    Service::with([active("b1", "Social")]).check(
        r#"
$ break Social 5
Taking a 5 min break from “Social”
> {"cmd":"take_break","id":"b1","minutes":5}
"#,
    );
}

#[test]
fn unlocking() {
    let mut focus = block("b1", "Focus");
    focus.lock_reason = Some(LockKind::Password);
    let service = Service::new(make!(Status, blocks: [focus]), |_, request| match request {
        Request::UnlockChallenge { .. } => Response::ok("abc-123"),
        Request::RequestCooldownUnlock { .. } => Response::ok(NOW + 900.0),
        _ => Response::ok(()),
    });
    // These want something typed, but tests may have no terminal.
    let session = "the running session for “Focus” (5 minutes):";
    let settings = "settings for “Focus” (15 minutes):";
    for lock in [LockKind::Random, LockKind::Password] {
        // The lock of the block counts if there is no other reason.
        for reason in [Some(lock), None] {
            service.change(|b| (b.lock_reason, b.config_mut().lock) = (reason, lock));
            for (scope, what) in [
                ("", session),
                (" session", session),
                (" settings", settings),
            ] {
                let (_, text) = service.run(Some(""), &format!("unlock Focus{scope}"));
                let expected = match lock {
                    LockKind::Password => format!("Password to unlock {what} \n"),
                    _ => format!("Type this text to unlock {what}\n\nabc-123\n\n> "),
                };
                assert!(text.starts_with(&expected), "{text}");
            }
        }
    }
    service.requests.lock().unwrap().clear();

    service.change(|b| (b.lock_reason, b.config_mut().lock) = (None, LockKind::Cooldown));
    service.check(
        r#"
$ unlock Focus settings < -
Cooldown unlock requested for settings of “Focus” (15 minutes).
Settings stay locked until 14:15. Run “deepworkctl unlock Focus settings” during the 5-minute claim window to confirm, or “deepworkctl cancel-unlock Focus” to abort.
> {"cmd":"request_cooldown_unlock","id":"b1"}
"#,
    );
    service.change(|b| (b.cooldown_unlock_at, b.active) = (NOW + 600.0, true));
    service.check(
        r#"
$ unlock Focus < -
Cooldown unlock for the running session of “Focus” is counting down (10 min left, ready at 14:10).
Blocking stays active until you confirm during the claim window.
Run “deepworkctl unlock Focus session” during the 5-minute claim window to confirm, or “deepworkctl cancel-unlock Focus” to abort.
"#,
    );
    service.change(|b| b.cooldown_unlock_at = NOW - 10.0);
    service.check(
        r#"
$ unlock Focus settings < -
Unlocked settings for “Focus” for 15 minutes
> {"cmd":"unlock","id":"b1","response":"","scope":"settings"}
"#,
    );
}

/// A service that keeps the blocks, lists and settings it is given.
fn keeping(status: Status) -> Service {
    Service::new(status, |status, request| match request {
        Request::CreateBlock { config, .. } => {
            let id = format!("b{}", status.blocks.len() + 1);
            status
                .blocks
                .push(make!(BlockStatus, id: id.clone(), config: config));
            Response::ok(id)
        }
        Request::SetSettings { settings } => {
            status.settings = settings;
            Response::ok(())
        }
        Request::CreateCustomList { mut list } => {
            list.id = "custom:1".into();
            status.custom_lists.push(list);
            Response::ok("custom:1")
        }
        Request::UpdateCustomList { list, .. } => {
            status.custom_lists = vec![list];
            Response::ok(())
        }
        Request::DeleteCustomList { .. } => {
            status.custom_lists.clear();
            Response::ok(())
        }
        _ => Response::ok(NOW + 7200.0),
    })
}

#[test]
fn adding_and_cloning_blocks() {
    let config = make!(
        BlockConfig, name: "Social", websites: ["reddit.com"], apps: ["steam"],
        lists: ["social"], lock: LockKind::Strict, protect_until: 2_000_000_000.0,
    );
    let source = make!(BlockStatus, id: "b1", config: config.clone());
    let service = keeping(make!(Status, blocks: [source]));
    service.check(
        r#"
$ clone Social
Cloned “Social” as “Social (Copy)” [b2]. Start it with: deepworkctl start "Social (Copy)" <minutes>
> {"cmd":"create_block","config":…
$ clone social
Cloned “Social” as “Social (Copy 2)” [b3]. Start it with: deepworkctl start "Social (Copy 2)" <minutes>
> {"cmd":"create_block","config":…
$ clone Social Weekend
Cloned “Social” as “Weekend” [b4]. Start it with: deepworkctl start Weekend <minutes>
> {"cmd":"create_block","config":…
$ add Weekend a.com
Created “Weekend” [b5]. Start it with: deepworkctl start b5 <minutes>
> {"cmd":"create_block","config":…
$ add Games app:steam
Created “Games” [b6]. Start it with: deepworkctl start Games <minutes>
> {"cmd":"create_block","config":…
$ clone Missing
deepworkctl: no such block “Missing”
exit 1
"#,
    );
    let blocks = service.status().blocks.clone();
    for b in &blocks[1..4] {
        let name = b.config.name.as_str();
        let expected = make!(BlockConfig, ..config.clone(), name: name, protect_until: 0.0);
        assert_eq!(*b.config, expected);
    }
    // New blocks don't have a color that others have.
    assert_ne!(blocks[4].config.color, blocks[5].config.color);

    let service = Service::with([with_lock(LockKind::Password)]);
    let text = service.run(None, "clone Deep").1;
    assert!(
        text.ends_with("block requires an interactive terminal on stdin"),
        "{text}"
    );
}

#[test]
fn freezing() {
    let status = make!(Status, capabilities: Capabilities::all("Linux"));
    let service = keeping(status);
    let settings = |schedule: &[[u32; 2]], enabled| {
        let schedule = schedule.to_vec();
        let expected = make!(
            Settings, freeze_schedule: schedule, freeze_schedule_enabled: enabled,
        );
        assert_eq!(service.status().settings, expected);
    };
    service.check(
        r#"
$ freeze show
Freeze schedule: disabled (No times selected)
$ freeze enable
Freeze schedule enabled (no times configured yet — use `deepworkctl freeze set <days>:<HH:MM>-<HH:MM>`).
> {"cmd":"set_settings","settings":…
$ freeze disable -y
Freeze schedule disabled.
> {"cmd":"set_settings","settings":…
$ freeze set mon:12:00-13:00
Freeze schedule updated (Mon 12:00–13:00; disabled).
> {"cmd":"set_settings","settings":…
"#,
    );
    settings(&[[720, 780]], false);
    service.check(
        r#"
$ freeze set --enable mon:15:00-16:00
Freeze schedule updated (Mon 15:00–16:00; enabled).
> {"cmd":"set_settings","settings":…
$ freeze set mon:15:00-15:30
deepworkctl: refusing to shorten the freeze schedule without a terminal; pass --yes to confirm
exit 1
$ freeze set mon:15:00-15:30 < y
Freeze schedule updated (Mon 15:00–15:30; enabled).
Remove scheduled freeze time from the active freeze schedule? [y/N]
> {"cmd":"set_settings","settings":…
$ freeze enable
Freeze schedule enabled.
> {"cmd":"set_settings","settings":…
$ freeze show
Freeze schedule: enabled (Mon 15:00–15:30)
Next scheduled freeze: 15:00 (in 1 h)
$ freeze skip --yes
Skipped the next scheduled freeze (until 16:00).
> {"cmd":"skip_next_freeze"}
$ freeze resume
No scheduled freeze is currently skipped.
"#,
    );
    settings(&[[900, 930]], true);
    let skip = |start, skipped| {
        let mut status = service.status();
        status.settings.freeze_schedule = vec![start];
        status.freeze_skip_until = skipped;
    };
    skip([900, 960], NOW + 7200.0);
    service.check(
        r#"
$ freeze show
Freeze schedule: enabled (Mon 15:00–16:00)
Next occurrence skipped until 16:00.
Next scheduled freeze: 22 Jun 15:00 (in 7 d 1 h)
$ freeze resume
Scheduled freeze restored.
> {"cmd":"resume_freeze_schedule"}
"#,
    );
    // Restoring one that is on right now locks the computer.
    skip([780, 900], NOW + 3600.0);
    service.check(
        r#"
$ freeze resume
deepworkctl: refusing to restore the active freeze window without a terminal; pass --yes to confirm
exit 1
$ freeze resume < no
Cancelled.
A skipped freeze window is active right now — restoring it will lock your computer immediately until 15:00. Continue? [y/N]
$ freeze clear --yes
Freeze schedule cleared and disabled.
> {"cmd":"set_settings","settings":…
"#,
    );
    settings(&[], false);
    let mut status = service.status();
    (status.frozen_until, status.freeze_skip_until) = (NOW + 600.0, 0.0);
    drop(status);
    service.check(
        "
$ freeze show
Active freeze: until 14:10 (10 min remaining)
Freeze schedule: disabled (No times selected)
",
    );
    service.status().capabilities = make!(Capabilities, os: "Windows");
    service.check(
        "
$ freeze show
Freeze isn't available on Windows yet.
$ freeze resume
deepworkctl: Freeze isn't available on Windows yet.
exit 1
",
    );
}

#[test]
fn locked_tells_scripts_by_its_exit_code() {
    let service = Service::with([block("b1", "Deep")]);
    for (frozen_until, locked, code) in [
        (0.0, false, 1),
        (NOW - 100.0, false, 1),
        (NOW + 100.0, false, 0),
        (0.0, true, 0),
    ] {
        service.status().frozen_until = frozen_until;
        service.change(|b| b.locked = locked);
        assert_eq!(service.run(None, "locked"), (code, String::new()));
    }
}

#[test]
fn status_for_scripts_and_dismissed_warnings() {
    let recovery = StateRecoveryStatus {
        outcome: StateRecoveryOutcome::ResetToEmpty,
        reason: "Lost.".into(),
        corrupt_path: None,
    };
    let status = make!(
        Status, version: "0.4.0", blocks: [block("b1", "Work")], state_recovery: Some(recovery),
    );
    let service = Service::new(status, |status, _| {
        status.state_recovery = None;
        Response::ok(())
    });
    service.check(
        r#"
$ status
Warning: Lost.
Run “deepworkctl dismiss-recovery” to clear this warning.
   Work  off  blocks nothing   [b1]
$ status --dismiss-recovery
Dismissed state recovery warning.
   Work  off  blocks nothing   [b1]
> {"cmd":"dismiss_state_recovery"}
"#,
    );
    let (_, text) = service.run(None, "status --dismiss-recovery --json");
    let shown: Status = serde_json::from_str(&text).unwrap();
    assert_eq!((&*shown.version, &*shown.blocks[0].id), ("0.4.0", "b1"));
}

#[test]
fn diagnostics_have_no_private_details() {
    let mut secret = block("blk-private", "Secret Block Name");
    secret.config_mut().websites = vec!["private-site.example".into()];
    let service = Service::with([secret]);
    service.status().version = "0.4.2".into();
    service.status().capabilities = Capabilities::all("Linux");
    let (_, text) = service.run(None, "diagnostics");
    assert!(
        text.contains("OS: Linux\n") && text.contains("Service version: 0.4.2"),
        "{text}"
    );
    for private in [
        "Connection error:",
        "Secret Block Name",
        "private-site",
        "blk-private",
    ] {
        assert!(!text.contains(private), "{text}");
    }
}

/// Takes this many lines, like `head`.
struct Head(usize, Vec<u8>);

impl Write for Head {
    fn write(&mut self, text: &[u8]) -> std::io::Result<usize> {
        let lines = self.1.iter().filter(|&&byte| byte == b'\n').count();
        if lines == self.0 {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.1.write(text)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn following_events_survives_a_restart_of_the_service() {
    let answer = |seqs: &[u64]| {
        let events: Vec<Event> = seqs.iter().map(|&seq| event(seq, "Work")).collect();
        move |request| match request {
            Request::Events { since } => {
                let events = events.iter().filter(|event| event.seq > since);
                Response::ok(events.collect::<Vec<_>>())
            }
            _ => Response::err("unexpected request"),
        }
    };
    let follow = |client, lines, args: &[&str]| {
        let mut out = Head(lines, vec![]);
        let result = Cli {
            client,
            interactive: false,
            input: &mut &b""[..],
            out: &mut out,
            err: &mut vec![],
            sync_memory: None,
        }
        .run(args);
        // Nobody reads any more, which is no error.
        assert_eq!(result, Err(CliExit::silent(0)));
        let text = String::from_utf8(out.1).unwrap();
        let events = text
            .lines()
            .map(|line| serde_json::from_str::<Event>(line).unwrap());
        events.map(|event| event.seq).collect::<Vec<_>>()
    };
    let daemon = MockDaemon::start(answer(&[9, 10]));
    let since = ["events", "--json", "--since=8", "-f"];
    assert_eq!(follow(daemon.client(), 1, &since), [9]);
    assert_eq!(follow(daemon.client(), 1, &since[..3]), [9]);

    let polls = Arc::new(Mutex::new(0));
    let polls_bg = polls.clone();
    let (at_first, later) = (answer(&[9, 10]), answer(&[9, 10, 11]));
    let first = MockDaemon::start_at(None, 1, move |request, _, _| {
        let mut polls = polls_bg.lock().unwrap();
        *polls += 1;
        if *polls == 1 {
            at_first(request)
        } else {
            later(request)
        }
    });
    let client = first.client();
    let restart = thread::spawn(move || {
        while *polls.lock().unwrap() < 2 {
            thread::sleep(Duration::from_millis(1));
        }
        let path = first.path().to_owned();
        drop(first);
        thread::sleep(Duration::from_millis(40));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // It numbers its events from 1 again.
        let events = answer(&[1, 2]);
        MockDaemon::start_at(Some(&path), 1, move |request, _, _| events(request))
    });
    assert_eq!(
        follow(client, 2, &["events", "--json", "--follow"]),
        [11, 1]
    );
    drop(restart.join().unwrap());
}

#[test]
fn export_and_import() {
    let service = Service::new(Status::default(), |_, request| match request {
        Request::ExportConfig { include_stats } => {
            let stats = include_stats.then(Default::default);
            Response::ok(make!(ExportBundle, format_version: 1u32, stats: stats))
        }
        Request::ImportConfig {
            bundle,
            mode,
            import_stats,
        } => {
            let how = format!("{mode:?} {import_stats}");
            Response::ok(make!(
                ImportReport, blocks_added: bundle.blocks.len(), warnings: vec![how],
            ))
        }
        _ => Response::err("unexpected request"),
    });
    let dir = temp_dir();
    let path = dir.join("backup.json");
    let bundle = make!(ExportBundle, format_version: 1u32);
    let json = serde_json::to_string_pretty(&bundle).unwrap();
    let expected = r#"
$ export
JSON
> {"cmd":"export_config","include_stats":false}
$ export -
JSON
> {"cmd":"export_config","include_stats":false}
$ export --include-stats FILE
Exported 0 blocks and statistics to FILE
> {"cmd":"export_config","include_stats":true}
$ export FILE
Exported 0 blocks to FILE
> {"cmd":"export_config","include_stats":false}
$ import FILE
Nothing to import.
warning: Merge false
> {"cmd":"import_config","bundle":…
$ import --mode replace --include-stats - < {"format_version":1,"blocks":[]}
Nothing to import.
warning: Replace true
> {"cmd":"import_config","bundle":…
$ import - < {"name":"Social","web":["a.com","@@b.a.com","c.com/x"],"win":["Discord"],"apps":["steam"],"schedule":[{"day":"mon"}]}
Converted from Cold Turkey Blocker: 2 domains, 1 exception, 1 window title, 1 app, 1 unsupported rule skipped
Imported: 1 added.
warning: Merge false
> {"cmd":"import_config","bundle":…
$ import --mode=merge - < sites1=cnn.com bbc.com +docs.bbc.com
Converted from LeechBlock NG: 2 domains, 1 exception
Imported: 1 added.
warning: Merge false
> {"cmd":"import_config","bundle":…
"#;
    service.check(
        &expected
            .replace("FILE", path.to_str().unwrap())
            .replace("JSON", &json),
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), json + "\n");
    for (text, error) in [
        (
            r#"{"format_version":1,"blocks":"oops"}"#,
            "invalid backup JSON",
        ),
        (
            &" ".repeat(deepwork_core::protocol::MAX_IPC_FRAME + 1),
            "4 MiB",
        ),
        ("not json", ""),
    ] {
        let (code, text) = service.run(Some(text), "import -");
        assert!(code == 1 && text.contains(error), "{text}");
    }
}

#[test]
fn custom_lists() {
    let service = keeping(Status::default());
    let dir = temp_dir();
    let path = dir.join("list.txt");
    let list = |name: &str, url: Option<&str>, websites: &[&str]| {
        let expected = make!(
            CustomList, id: "custom:1", name: name, source_url: url.map(Into::into),
            websites: websites.iter().map(|site| site.to_string()).collect::<Vec<_>>(),
        );
        assert_eq!(service.status().custom_lists, [expected]);
    };
    let check = |text: &str| service.check(&text.replace("FILE", path.to_str().unwrap()));
    std::fs::write(&path, "b.com\n# comment\nc.com\nnot a site\n").unwrap();
    check(
        r#"
$ list create News b.com a.com --file FILE
Created custom list “News” [custom:1] with 3 websites (1 lines skipped). Use it in a new block with: deepworkctl add <name> list:custom:1
> {"cmd":"create_custom_list","list":…
$ list edit news --add d.com --add=a.com --remove b.com
Updated custom list “News” [custom:1] (3 websites)
> {"cmd":"update_custom_list","id":"custom:1","list":…
"#,
    );
    list("News", None, &["c.com", "a.com", "d.com"]);
    check(
        r#"
$ list edit list:custom:1 --url https://a.com/x --name Reading --remove c.com
Updated custom list “Reading” [custom:1] (2 websites)
> {"cmd":"update_custom_list","id":"custom:1","list":…
"#,
    );
    list("Reading", Some("https://a.com/x"), &["a.com", "d.com"]);
    let lists = service.run(None, "lists");
    assert!(lists.1.contains("Reading"));
    assert_eq!(service.run(None, "list"), lists);
    assert_eq!(service.run(None, "list ls"), lists);
    std::fs::write(&path, "e.com").unwrap();
    check(
        r#"
$ list edit custom:1 --clear-url --file FILE
Updated custom list “Reading” [custom:1] (1 website)
> {"cmd":"update_custom_list","id":"custom:1","list":…
$ list refresh Reading
deepworkctl: custom list “Reading” has no source URL (pass --url <https-url>)
exit 1
"#,
    );
    list("Reading", None, &["e.com"]);
    check(
        r#"
$ list delete Reading
Deleted custom list “Reading” [custom:1]
> {"cmd":"delete_custom_list","id":"custom:1"}
$ list delete list:x
deepworkctl: no such custom list “list:x”
exit 1
"#,
    );
}

#[test]
fn refused_changes_of_custom_lists() {
    let list = make!(CustomList, id: "custom:news", name: "News", websites: ["a.com", "b.com"]);
    let waits = |minutes: f64, list: &str, action| {
        let mut b = active("b1", "Focus");
        b.config_mut().lists = vec![list.into()];
        b.exit_cooldown_until = NOW + minutes * 60.0;
        b.exit_cooldown_action = Some(action);
        b
    };
    let update = ExitCooldownAction::Update;
    // The last one counts, of those that wait for this.
    let blocks = [
        waits(1.0, "custom:news", update),
        waits(2.0, "custom:news", update),
        waits(9.0, "custom:news", ExitCooldownAction::Stop),
        waits(9.0, "custom:other", update),
    ];
    let status = make!(Status, blocks: blocks, custom_lists: vec![list]);
    let service = Service::new(status, |_, request| match request {
        // The service only locks what removes websites, but the tip is the same.
        Request::UpdateCustomList { list, .. } if list.name == "Locked" => {
            Response::refusal(ErrorCode::Locked, "It is locked.")
        }
        _ => Response::refusal(ErrorCode::Cooldown, "Not now."),
    });
    service.check(
        r#"
$ list edit News --remove b.com
deepworkctl: Not now.
Exit ready at 14:02 (2 min remaining). Run `deepworkctl list edit News ...` again then to confirm.
Tip: re-run with --merge to add new websites without removing existing ones.
> {"cmd":"update_custom_list","id":"custom:news","list":…
exit 1
$ list delete News
deepworkctl: Not now.
Exit ready at 14:02 (2 min remaining). Run `deepworkctl list delete News` again then to confirm.
> {"cmd":"delete_custom_list","id":"custom:news"}
exit 1
$ list edit News --name Locked
deepworkctl: It is locked.
Tip: re-run with --merge to add new websites without removing existing ones.
> {"cmd":"update_custom_list","id":"custom:news","list":…
exit 1
$ list edit News --name Locked --merge
deepworkctl: It is locked.
> {"cmd":"update_custom_list","id":"custom:news","list":…
exit 1
"#,
    );
}

#[test]
fn coach_cli_commands_work_end_to_end() {
    use deepwork_core::coach::{
        ANY_TAG, CoachInsights, CoachStatus, CoachVisualState, ContextWeight, DayPart,
        DayPartFocus, DriftEntryCount, DriftTriggerSummary, Feedback, ParkingItemStatus,
        ParkingLotItem, ParkingTargetKind, PostSessionReview, TagFocusSpan, TargetKind,
    };

    stop_clock(NOW);
    let coach_status = CoachStatus {
        session_id: "c1".into(),
        intent: "Thesis Expose".into(),
        workflow_tag: Some("writing".into()),
        started_at: NOW,
        planned_end_at: NOW + 1800.0,
        visual_state: CoachVisualState::Focused,
        focus_secs: 600,
        drift_secs: 60,
        switches_per_min: 1.5,
        parked_count: 1,
        desktop_tracking_available: true,
        ..Default::default()
    };
    let parked_item = ParkingLotItem {
        id: 7,
        session_id: Some("c1".into()),
        workflow_tag: Some("writing".into()),
        target_kind: ParkingTargetKind::Tab,
        title: "Cool Video".into(),
        domain: Some("youtube.com".into()),
        url: Some("https://youtube.com/watch?v=1".into()),
        app_id: None,
        note: "later".into(),
        parked_at: NOW + 300.0,
        revealed_at: Some(NOW + 1800.0),
        status: ParkingItemStatus::Pending,
    };
    let review = PostSessionReview {
        session_id: "c1".into(),
        intent: "Thesis Expose".into(),
        workflow_tag: Some("writing".into()),
        started_at: NOW,
        ended_at: NOW + 1800.0,
        focus_secs: 1500,
        drift_secs: 180,
        idle_secs: 120,
        focus_ratio: 1500.0 / 1680.0,
        switch_count: 12,
        peak_switches_per_min: 4.0,
        peak_switch_at: Some(NOW + 900.0),
        top_drift_triggers: vec![DriftTriggerSummary {
            target_kind: TargetKind::Domain,
            target_key: "youtube.com".into(),
            drift_secs: 180,
            intervention_count: 1,
            by_meaning: true,
        }],
        parked_items: vec![parked_item.clone()],
    };

    let coach_status_resp = coach_status.clone();
    let review_resp = review.clone();
    let parked_resp = vec![parked_item];
    let attached_coach = Arc::new(Mutex::new(None));
    let attached_coach_bg = attached_coach.clone();
    let service = Service::new(
        make!(Status, blocks: [block("b1", "Social")]),
        move |status, req| match req {
            Request::StartCoachSession { .. } => {
                status.coach = Some(coach_status_resp.clone());
                Response::ok(&coach_status_resp)
            }
            Request::StopCoachSession => {
                status.coach = None;
                Response::ok(Some(&review_resp))
            }
            Request::CoachReview { .. } => Response::ok(Some(&review_resp)),
            Request::CoachParkingLot { .. } => Response::ok(&parked_resp),
            Request::CoachResetData { .. } => Response::ok(true),
            Request::CoachInsights { days } => Response::ok(CoachInsights {
                days,
                sessions: if days < 30 { 3 } else { 12 },
                focus_span_secs: Some(2400),
                tags: vec![TagFocusSpan {
                    workflow_tag: "writing".into(),
                    sessions: 7,
                    focus_span_secs: None,
                }],
                top_entries: vec![DriftEntryCount {
                    target_kind: TargetKind::Domain,
                    target_key: "reddit.com".into(),
                    count: 9,
                }],
                day_parts: vec![DayPartFocus {
                    part: DayPart::Morning,
                    sessions: 5,
                    focus_ratio: 0.914,
                }],
            }),
            Request::CoachRules => {
                let mut rule = ContextWeight::new(ANY_TAG, TargetKind::Domain, "reddit.com");
                rule.record(Feedback::Parked, NOW);
                Response::ok([rule])
            }
            Request::StartBlock { coach, .. } => {
                *attached_coach_bg.lock().unwrap() = coach;
                Response::ok(())
            }
            _ => Response::ok(()),
        },
    );

    let (code, out) = run_typing(
        service.daemon.client(),
        None,
        &["coach", "start", "Thesis Expose", "30", "--tag", "writing"],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Focus Coach active: “Thesis Expose”"), "{out}");
    assert!(out.contains("Tag: writing"), "{out}");

    let (code, out) = service.run(None, "coach status");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Focus Coach active: “Thesis Expose”"), "{out}");

    let (code, out) = service.run(None, "coach stop");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("Post-Session Review — “Thesis Expose”"),
        "{out}"
    );
    assert!(
        out.contains("youtube.com (3 min, 1 interventions, noticed by its title)"),
        "{out}"
    );

    let (code, out) = service.run(None, "coach review");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Post-Session Review"), "{out}");

    let dir = temp_dir();
    let export_path = dir.join("later.md");
    let export_arg = export_path.to_string_lossy().into_owned();
    let (code, out) = run_typing(
        service.daemon.client(),
        None,
        &["coach", "parking", "--export", &export_arg],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Exported 1 parked items"), "{out}");
    let md = std::fs::read_to_string(&export_path).unwrap();
    assert!(md.contains("https://youtube.com/watch?v=1"), "{md}");

    let (code, out) = service.run(None, "coach insights");
    let insights = "\
Focus Coach insights: 12 sessions in the last 30 days
  First distraction: after 40 min
    - writing: usually none (7 sessions)
  Distraction starts with:
    - reddit.com (9×)
  Focus by time of day:
    - Morning: 91% (5 sessions)
";
    assert_eq!((code, out.as_str()), (0, insights));
    let (code, out) = service.run(None, "coach insights --days 7");
    let few = "\
Not enough Focus Coach sessions yet: 3 of 5 in the last 7 days (at least 5 minutes each).
";
    assert_eq!((code, out.as_str()), (0, few));
    let (code, out) = service.run(None, "coach insights --days 0");
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("--days must be from 1 to 90"), "{out}");

    let (code, out) = service.run(None, "coach rules");
    let rules = "reddit.com [any tag]: Asks sooner (1× parked)\n";
    assert_eq!((code, out.as_str()), (0, rules));

    for scope in ["events", "rules"] {
        let (code, out) = service.run(None, &format!("coach reset --scope {scope} --yes"));
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("Focus Coach data reset."), "{out}");
    }

    let (code, out) = run_typing(
        service.daemon.client(),
        None,
        &[
            "start",
            "Social",
            "30",
            "--intent",
            "Write intro",
            "--tag",
            "writing",
        ],
    );
    assert_eq!(code, 0, "{out}");
    let reqs = service.requests.lock().unwrap();
    assert!(reqs.contains("\"cmd\":\"start_block\""), "{reqs}");
    assert!(reqs.contains("\"coach\":"), "{reqs}");
    let setup = attached_coach.lock().unwrap().clone().expect("coach setup");
    assert_eq!(setup.intent, "Write intro");
    assert_eq!(setup.workflow_tag.as_deref(), Some("writing"));
    assert_eq!(setup.duration_minutes, 30);
}
