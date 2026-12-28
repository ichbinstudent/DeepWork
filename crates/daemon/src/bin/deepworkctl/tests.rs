use std::time::{Duration, Instant};

use deepwork_core::VERSION;
use deepwork_core::client::Client;
use deepwork_core::lists::LISTS;
use deepwork_core::model::{
    AppMode, BlockConfig, COOLDOWN_CLAIM_WINDOW, CustomList, LockKind, fixed_zone,
};
use deepwork_core::protocol::{
    BlockStatus, BrowserPolicyStatus, Event, NetStatus, StateRecoveryOutcome, StateRecoveryStatus,
    Status,
};
use deepwork_core::testing::{rows, stop_clock};

use crate::args::{Length, new_block, schedule};
use crate::commands::Cli;
use crate::format::{event_text, filter_lists_text, find, shell_quote, started_text, status_text};
use crate::tty::TypedText;
use crate::{CliExit, USAGE};

/// Monday, 2026-06-15 at 14:00 (UTC).
const NOW: f64 = 1_781_532_000.0;

fn block(id: &str, name: &str) -> BlockStatus {
    stop_clock(NOW);
    make!(BlockStatus, id: id, config: make!(BlockConfig, name: name))
}

/// Runs a command while a person types something, or without a terminal.
/// Returns its exit code and all that it says.
fn run_typing(client: Client, typed: Option<&str>, args: &[&str]) -> (i32, String) {
    stop_clock(NOW);
    let (mut out, mut err) = (vec![], vec![]);
    let result = Cli {
        client,
        interactive: typed.is_some(),
        input: &mut typed.unwrap_or_default().as_bytes(),
        out: &mut out,
        err: &mut err,
        sync_memory: None,
    }
    .run(args);
    let exit = result.err().unwrap_or(CliExit::silent(0));
    let said = [out, err].concat();
    let said = String::from_utf8(said).unwrap() + &exit.message.unwrap_or_default();
    (exit.code, said)
}

fn without_service() -> Client {
    Client::new("/nonexistent/deepworkctl-unit-test.sock")
}

#[test]
fn commands_that_need_no_service_or_have_wrong_arguments() {
    let run = |args: &str| {
        let args: Vec<&str> = args.split_whitespace().collect();
        run_typing(without_service(), None, &args)
    };
    let help = (0, format!("{USAGE}\n"));
    for args in ["--help", "-h", "help"] {
        assert_eq!(run(args), help, "{args}");
    }
    let version = (0, format!("deepworkctl {VERSION}\n"));
    assert_eq!(run("--version"), version);
    assert_eq!(run("version"), version);
    assert_eq!(run("lists"), (0, filter_lists_text(&[]) + "\n"));

    // Help for one command has every form of it.
    let start = run("start --help");
    assert_eq!(start.0, 0);
    assert_eq!(start.1.matches("  deepworkctl start <block>").count(), 3);
    assert!(start.1.contains("start a block now") && !start.1.contains("cancel-scheduled"));
    assert_eq!(run("help start"), start);
    let list = run("list -h").1;
    assert!(list.contains("list refresh") && !list.contains("deepworkctl lists"));
    assert_eq!(run("doctor --help").0, 0);

    // The usage of the command is behind "wrong arguments".
    let wrong_arguments = "
        2 stop | 2 delete | 2 unlock | 2 cancel-unlock | 2 end-break | 2 end-break Social extra
        1 status extra | 1 start | 1 start Focus | 1 start Focus 60 70 | 1 cancel-scheduled
        1 start Focus --until 17:00 --until=18:00 | 1 start Focus 60 --at 14:00 --at=15:00
        1 cancel-scheduled --yes | 1 cancel-scheduled Focus --at 14:00 --at=15:00
        1 break | 1 break Social | 1 break Social 5 extra | 1 pause-schedule Work
        1 clone | 1 clone Social Copy Extra | 1 freeze | 1 freeze --yes | 1 freeze 15 20
        1 freeze --until 23:00 --until=23:30 | 1 freeze skip extra | 1 freeze resume extra
        1 freeze disable extra | 1 freeze clear extra | 1 freeze set
        1 list bogus | 1 list create | 1 list edit";
    for case in wrong_arguments.trim().split(['|', '\n']) {
        let (code, args) = case.trim().split_once(' ').unwrap();
        let command = args.split(' ').next().unwrap();
        let (exit, text) = run(args);
        let start = format!("deepworkctl: wrong arguments for “{command}”\nusage:\n  deepworkctl ");
        assert!(text.starts_with(&(start + command)), "{args}: {text}");
        assert_eq!(exit.to_string(), code, "{args}");
    }
    let other_errors = "
        2 | bogus | unknown command “bogus” (see: deepworkctl --help)
        2 | help bogus | unknown command “bogus”
        2 | locked | DeepWork service unavailable
        1 | status | DeepWork service unavailable
        1 | status --bogus | unknown flag “--bogus”
        1 | status --json=1 | unknown flag “--json=1”
        1 | events --bogus | unknown flag “--bogus”
        1 | events --since | --since requires a sequence number
        1 | events --since abc | invalid --since sequence “abc”
        1 | events --since=abc | invalid --since sequence “abc”
        1 | start Focus abc | minutes must be a number
        1 | start Focus 60 --until 17h | specify either minutes or --until, not both
        1 | start Focus --until | --until requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | start Focus --until= | --until requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | start Focus 60 --at | --at requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | start Focus 60 --at= | --at requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | start Focus --force 60 | unknown flag “--force”
        1 | cancel-scheduled Focus --at | --at requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | cancel-scheduled Focus --until 15h | unknown flag “--until”
        1 | break Social 0 | minutes must be a positive number
        1 | break Social -5 | minutes must be a positive number
        1 | break Social abc | minutes must be a positive number
        1 | unlock Work | unlock requires an interactive terminal on stdin
        1 | add Empty | name at least one website, list:ID, app:NAME or only:NAME
        1 | freeze abc | minutes must be a number
        1 | freeze 15 --until 23h | specify either minutes or --until, not both
        1 | freeze --until | --until requires a time (HH:MM or YYYY-MM-DDTHH:MM)
        1 | freeze --at 14h 15 | unknown flag “--at”
        1 | export --nope | unknown flag “--nope”
        1 | export a.json b.json | export takes at most one output file
        1 | import | import requires a file path or “-” for stdin
        1 | import a.json b.json | import requires a file path or “-” for stdin
        1 | import --nope a.json | unknown flag “--nope”
        1 | import --mode bogus a.json | --mode takes merge or replace
        1 | import /nonexistent.json | cannot open /nonexistent.json:
        1 | list create News --file /nonexistent | cannot open /nonexistent:
        1 | list edit x --merge | specify at least one change: --name, --url, --clear-url, --file,
        1 | list edit x --add | --add requires a domain
        1 | freeze set mon:08:00-21:00 | Each continuous scheduled freeze window can be at most 12 hours
        1 | freeze set mon:08:00-10:00 mon:10:15-12:00 | Scheduled freeze windows must leave at least a 30-min
        1 | list create News --url http://a.com/x | Remote list URL must use https:
        1 | list edit x --url https://a.com/x --clear-url | --url and --clear-url cannot be used together";
    for [code, args, expected] in rows(other_errors) {
        let (exit, text) = run(args);
        let expected = format!("deepworkctl: {expected}");
        assert!(text.starts_with(&expected), "{args}: {text}");
        assert_eq!(exit.to_string(), code, "{args}");
    }
    for args in [["clone", "Social", "  "], ["list", "create", " "]] {
        let (exit, text) = run_typing(without_service(), None, &args);
        assert!(
            exit == 1 && text.ends_with("name cannot be empty"),
            "{text}"
        );
    }
}

#[test]
fn add_arguments() {
    let add = |args: &str| new_block("Social", &args.split(' ').collect::<Vec<_>>());
    let block = add("--lock strict list:social @chat https://www.Reddit.com/r/x app:steam");
    let expected = make!(
        BlockConfig, name: "Social", lock: LockKind::Strict, lists: ["social", "chat"],
        websites: ["reddit.com/r/x"], apps: ["steam"],
    );
    assert_eq!(block, Ok(expected));
    for (args, lock) in [
        ("a.com", LockKind::Random),
        ("a.com --lock none", LockKind::None),
        ("--lock=random a.com", LockKind::Random),
        ("--lock cooldown --cooldown 20 a.com", LockKind::Cooldown),
    ] {
        let block = add(args).unwrap();
        let minutes = if lock == LockKind::Cooldown { 20 } else { 15 };
        assert_eq!(
            (block.lock, block.cooldown_minutes),
            (lock, minutes),
            "{args}"
        );
    }
    for id in ["list:custom:abc123", "@custom:abc123"] {
        assert_eq!(add(id).unwrap().lists, ["custom:abc123"]);
    }
    let errors = "
        list:nope | no filter list “nope” (see: deepworkctl lists)
        list:custom: | no filter list “custom:”
        a.com --app steam | unknown flag “--app”
        a.com --lock | --lock requires none, random, cooldown or strict
        a.com --lock hardcore | --lock takes none, random, cooldown or strict
        a.com --cooldown 2 | --cooldown takes 5 to 120 minutes
        a.com --cooldown 180 | --cooldown takes 5 to 120 minutes
        app:steam only:/usr/bin/x | a block either blocks apps (app:) or allows only some
        not_a_site | not_a_site: ";
    for [args, expected] in rows(errors) {
        let error = add(args).unwrap_err();
        assert!(error.starts_with(expected), "{args}: {error}");
    }

    let only = |apps: &[&str]| {
        let args: Vec<String> = apps.iter().map(|app| format!("only:{app}")).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        new_block("Focus", &args)
    };
    let allowed: &[&[&str]] = if cfg!(target_os = "linux") {
        &[
            &["/usr/bin/project-meta", "/usr/bin/alacritty"],
            &["flatpak:org.mozilla.firefox", "snap:obsidian_obsidian"],
        ]
    } else {
        &[&["project-meta", "alacritty"]]
    };
    for apps in allowed {
        let block = only(apps).unwrap();
        assert_eq!(block.app_mode, AppMode::Allow);
        assert_eq!(block.apps, *apps);
    }
    #[cfg(target_os = "linux")]
    {
        for app in [
            "flatpak:firefox",
            "snap:obsidian",
            "project-meta",
            "cmd:project-meta",
            "/usr/bin/../bin/firefox",
        ] {
            assert!(only(&[app]).is_err(), "{app}");
        }
        assert!(add("app:steam app:cmd:net.minecraft.client").is_ok());
    }
}

#[test]
fn lengths_and_windows() {
    deepwork_core::model::pin_zone(fixed_zone(0));
    let minutes = |time, max, after| Length::Until(time).minutes(NOW, (max, "12 hours"), after);
    let hours = |n: f64| NOW + n * 3600.0;
    assert_eq!(minutes("17:00", 10_000, None), Ok(180));
    // The next day.
    assert_eq!(minutes("09:00", 10_000, None), Ok(19 * 60));
    // What is on already doesn't get shorter.
    assert!(minutes("15:30", 10_000, Some(hours(2.0))).is_err());
    assert!(minutes("16:00", 10_000, Some(hours(2.0))).is_err());
    assert_eq!(minutes("16:30", 10_000, Some(hours(2.0))), Ok(150));
    assert_eq!(minutes("23:30", 12 * 60, None), Ok(570));
    let too_long = minutes("09:00", 12 * 60, None);
    assert_eq!(too_long, Err("Choose a time within 12 hours".into()));

    let window = |length: Length<'_>, at| length.window(at, NOW);
    let (ninety, eleven) = (Length::Minutes(90), Length::Until("11:00"));
    assert_eq!(window(ninety, "15:00"), Ok((hours(1.0), hours(2.5))));
    // The end is on the day of the start.
    assert_eq!(
        window(eleven, "2026-06-16T09:00"),
        Ok((hours(19.0), hours(21.0)))
    );
    let past = window(ninety, "2026-06-15T13:00");
    assert_eq!(past, Err("Choose a start time in the future".into()));
    for minutes in [0, 30 * 24 * 60 + 1] {
        let error = window(Length::Minutes(minutes), "15:00").unwrap_err();
        assert_eq!(error, "Pick a duration between 1 minute and 30 days");
    }
}

#[test]
fn freeze_times() {
    const DAY: u32 = 1440;
    let noon = |day: u32| [day * DAY + 720, day * DAY + 780];
    for (text, days) in [
        ("daily:12:00-13:00", &[0, 1, 2, 3, 4, 5, 6][..]),
        ("weekdays:12:00-13:00", &[0, 1, 2, 3, 4]),
        ("weekends:12:00-13:00", &[5, 6]),
        ("Mon,wed-thursday,mon:12:00-13:00", &[0, 2, 3]),
        ("sat-mon:12:00-13:00", &[0, 5, 6]),
    ] {
        let expected: Vec<_> = days.iter().map(|&day| noon(day)).collect();
        assert_eq!(schedule(text), Ok(expected), "{text}");
    }
    // Overnight, into the next day.
    let night = schedule("mon-fri:23:00-07:00").unwrap();
    let night = deepwork_core::model::validate_freeze_schedule(&night).unwrap();
    assert!(night.contains(&[1380, 1860]), "{night:?}");
    assert!(schedule("mon:23:00-24:00").is_ok());
    let errors = "
        12:00-13:00 | unknown day “12” (use mon..sun, weekdays, weekends, or daily)
        :12:00-13:00 | missing day specification
        mon | invalid schedule “mon” (expected <days>:<HH:MM>-<HH:MM>, e.g. mon-fri:23:00-07:00)
        mon:12:00 | invalid schedule “mon:12:00”
        mon:24:00-13:00 | invalid time “24:00” (expected 00:00 to 23:59)
        mon:12:60-13:00 | invalid time “12:60”
        mon:12:00-12:00 | start and end time must differ";
    for [text, expected] in rows(errors) {
        let error = schedule(text).unwrap_err();
        assert!(error.starts_with(expected), "{text}: {error}");
    }
}

#[test]
fn hints_can_be_pasted_into_a_shell() {
    for (arg, expected) in [
        ("Social", "Social"),
        ("My games", "\"My games\""),
        ("", "\"\""),
        #[cfg(unix)]
        ("$HOME & co", "'$HOME & co'"),
        #[cfg(unix)]
        ("Don't! ever", r"'Don'\''t! ever'"),
    ] {
        assert_eq!(shell_quote(arg), expected);
    }
}

#[test]
fn blocks_are_found_by_id_or_unique_name() {
    let blocks = [
        block("id-1", "Social"),
        block("id-2", "social"),
        block("id-3", "Work"),
    ];
    let find = |key| {
        let found = find(&blocks, "block", key, key, |b| (&b.id, &b.config.name));
        found.map(|b| b.id.as_str())
    };
    assert_eq!(find("id-1"), Ok("id-1"));
    assert_eq!(find("id-2"), Ok("id-2"));
    assert_eq!(find("work"), Ok("id-3"));
    let several = "multiple blocks match “Social” (IDs: id-1, id-2); specify an ID instead";
    assert_eq!(find("Social"), Err(several.into()));
    assert_eq!(find("nope"), Err("no such block “nope”".into()));
}

/// The text that is typed when these keys arrive this many milliseconds after
/// each other, and what the terminal shows.
fn typed(keys: &[(u64, &[u8])]) -> (Result<bool, String>, String, Vec<u8>) {
    let (mut typed, mut shown, mut at) = (TypedText::default(), vec![], Instant::now());
    let mut result = Ok(false);
    for (wait, key) in keys {
        assert_eq!(result, Ok(false));
        at += Duration::from_millis(*wait);
        result = typed.read(key, at, &mut shown);
    }
    (result, typed.text, shown)
}

#[test]
fn random_texts_have_to_be_typed() {
    let slowly = b"AbCdEfGh".map(|key| [key]);
    let slowly: Vec<(u64, &[u8])> = slowly.iter().map(|key| (80, &key[..])).collect();
    assert_eq!(
        typed(&slowly),
        (Ok(false), "AbCdEfGh".into(), b"AbCdEfGh".into())
    );
    let keys: [(u64, &[u8]); 7] = [
        (0, b"a"),
        (100, "ß".as_bytes()),
        (100, b"\x7f"),
        // An arrow key.
        (100, b"\x1b[A"),
        (100, b""),
        (100, b"c"),
        (100, b"\r"),
    ];
    let shown = "aß\x08 \x08c\r\n".into();
    assert_eq!(typed(&keys), (Ok(true), "ac".into(), shown));
    for cancel in [b"\x03", b"\x04"] {
        assert_eq!(typed(&[(0, cancel)]).0, Err("cancelled".into()));
    }
    for pasted in [
        &[(0, &b"pasted"[..])][..],
        &[(0, b"\x1b[200~abc")],
        &[(0, b"a"), (2, b"b"), (2, b"c"), (2, b"d")],
    ] {
        let error = typed(pasted).0.unwrap_err();
        assert!(error.starts_with("pasting is disabled"), "{error}");
    }
}

/// The status of a block with this change, but not its name and ID.
fn status_of(change: impl FnOnce(&mut BlockStatus)) -> String {
    let mut block = block("b1", "Work");
    change(&mut block);
    let text = status_text(&make!(Status, blocks: [block]), NOW);
    let rest = text
        .split_once(" Work  ")
        .and_then(|(_, rest)| rest.split_once("   [b1]"));
    rest.unwrap().0.replace("  blocks nothing", "")
}

fn active(b: &mut BlockStatus) {
    (b.active, b.window_end) = (true, Some(NOW + 1800.0));
}

#[test]
fn status_of_a_block() {
    fn paused(b: &mut BlockStatus) {
        b.schedule_paused_until = NOW + 3600.0;
    }
    /// A break of its own and from the Pomodoro rhythm.
    fn on_break(b: &mut BlockStatus, own: f64, pomodoro: Option<f64>) {
        (b.active, b.on_break, b.paused) = (true, true, own > 0.0);
        b.pause_until = NOW + own;
        b.pomodoro = pomodoro.map(|left| (true, left));
    }
    fn limited(b: &mut BlockStatus) {
        (
            b.config_mut().usage_limit_enabled,
            b.config_mut().usage_limit_minutes,
        ) = (true, 60);
        b.usage_left = 1800.0;
    }
    fn allowance(b: &mut BlockStatus, left: f64) {
        (b.config_mut().allowance_minutes, b.allowance_left) = (30, left);
    }
    fn sessions(b: &mut BlockStatus, n: usize) {
        b.upcoming_sessions = vec![[NOW + 3600.0, NOW + 10800.0]; n];
    }
    type Change = (&'static str, fn(&mut BlockStatus));
    let changes: &[Change] = &[
        ("off", |_| {}),
        ("active, 30 min left", active),
        ("on break, 5 min left", |b| on_break(b, 300.0, None)),
        ("on break, 3 min left", |b| on_break(b, 0.0, Some(180.0))),
        ("on break, 10 min left", |b| on_break(b, 600.0, Some(120.0))),
        // Neither what is left of the day nor the wait for the next break.
        ("on break, 10 min left", |b| {
            on_break(b, 600.0, None);
            allowance(b, 900.0);
            b.break_cooldown_until = NOW + 240.0;
        }),
        ("off (usage limit: 30 min left)", limited),
        ("active, 30 min left (usage limit reached)", |b| {
            active(b);
            limited(b);
            b.usage_exhausted = true;
        }),
        ("off", |b| b.usage_left = 1800.0),
        ("off (break: 15 min left)", |b| allowance(b, 900.0)),
        ("off (break: none left)", |b| allowance(b, 30.0)),
        ("off (break cooldown: 4 min left)", |b| {
            allowance(b, 600.0);
            b.break_cooldown_until = NOW + 240.0;
        }),
        ("off (cooldown: 1 min left)", |b| {
            b.cooldown_unlock_at = NOW + 60.0
        }),
        ("off (cooldown ready: 5 min to confirm)", |b| {
            b.cooldown_unlock_at = NOW
        }),
        ("off", |b| {
            b.cooldown_unlock_at = NOW - COOLDOWN_CLAIM_WINDOW
        }),
        ("off (undo grace: 42s)", |b| b.undo_grace_until = NOW + 41.5),
        ("starts in 4 min (committed)", |b| {
            (b.commitment_locked, b.next_sched_start) = (true, Some(NOW + 240.0));
        }),
        ("committed", |b| b.commitment_locked = true),
        ("schedule paused until 15:00", paused),
        ("active, 30 min left (schedule paused until 15:00)", |b| {
            active(b);
            paused(b);
        }),
        ("off (scheduled: 15:00 for 2 h)", |b| sessions(b, 1)),
        ("off (scheduled: 15:00 for 2 h (+2 more))", |b| {
            sessions(b, 3)
        }),
    ];
    for (expected, change) in changes {
        assert_eq!(status_of(change), *expected);
    }
}

#[test]
fn status_shows_locks_and_what_is_blocked() {
    for (kind, name) in [
        (LockKind::Random, "lock: random"),
        (LockKind::Password, "lock: password"),
        (LockKind::Cooldown, "lock: cooldown"),
        (LockKind::Restart, "lock: restart"),
        (LockKind::Strict, "lock: strict"),
        (LockKind::Hardcore, "lock: hardcore"),
        (LockKind::None, "locked"),
    ] {
        // The lock of the block counts if there is no other reason.
        for (reason, lock) in [
            (None, kind),
            (Some(LockKind::None), kind),
            (Some(kind), LockKind::None),
        ] {
            let text = status_of(|b| {
                (b.locked, b.lock_reason, b.config_mut().lock) = (true, reason, lock);
            });
            let expected = format!("   ({name})");
            assert!(
                text.starts_with("off") && text.ends_with(&expected),
                "{text}"
            );
        }
    }

    let mut long = block("id1", "Deep focus and some more writing");
    long.config = make!(
        BlockConfig, ..BlockConfig::clone(&long.config), websites: ["reddit.com"], apps: ["steam", "discord"],
        lists: ["custom:a", "custom:b"], url_patterns: ["a/*"], window_titles: ["x", "y"],
    )
    .into();
    long.effective_website_count = 1;
    let mut work = block("id2", "Work");
    active(&mut work);
    let status = make!(Status, blocks: [long, work], frozen_until: NOW + 60.0);
    let expected = "❄  Frozen for 1 min
   Deep focus and some more writing  off                  1 website, 2 apps, 1 URL pattern, \
                    2 window titles (lists: custom:a, custom:b)   [id1]
   Work                              active, 30 min left  blocks nothing   [id2]";
    assert_eq!(status_text(&status, NOW), expected);
}

#[test]
fn status_warnings() {
    let empty = "No blocks yet. Open DeepWork or use “deepworkctl add” to create one.";
    assert_eq!(status_text(&Status::default(), NOW), empty);
    let dismiss = "Run “deepworkctl dismiss-recovery” to clear this warning.";
    let recovered = |outcome, reason: &str, path: Option<&str>| {
        let recovery = StateRecoveryStatus {
            outcome,
            reason: reason.into(),
            corrupt_path: path.map(Into::into),
        };
        status_text(&make!(Status, state_recovery: Some(recovery)), NOW)
    };
    let text = recovered(
        StateRecoveryOutcome::ResetToEmpty,
        "Lost.",
        Some("/a.corrupt"),
    );
    let path = "Unreadable state file preserved at: /a.corrupt";
    assert_eq!(text, format!("Warning: Lost.\n{path}\n{dismiss}\n{empty}"));
    for (outcome, expected) in [
        (
            StateRecoveryOutcome::RestoredFromBackup,
            "DeepWork restored the previous backup after a state file problem.",
        ),
        (
            StateRecoveryOutcome::ResetToEmpty,
            "DeepWork could not load saved state and started without saved blocks.",
        ),
        (
            StateRecoveryOutcome::Unknown,
            "DeepWork recovered from a state file problem on startup.",
        ),
    ] {
        let text = recovered(outcome, " ", None);
        assert_eq!(text, format!("Warning: {expected}\n{dismiss}\n{empty}"));
    }

    let error = |text: &str| Some(text.to_string());
    let warned = make!(
        Status,
        browser_policies: make!(
            BrowserPolicyStatus, error: error("permission denied"),
            firefox_skipped_non_admin: true, firefox_restart_required: true,
            firefox_restart_to_unblock: true, chromium_blocked_truncated: 3,
            chromium_allowed_truncated: 1, firefox_blocked_truncated: 2,
            firefox_exceptions_suppressed: 1,
        ),
        net: make!(NetStatus, error: error("nftables failed")),
    );
    let limit = "1,000-entry policy limit).";
    let expected = format!(
        "Warning: Browser policy update failed: permission denied
Warning: Firefox was skipped because its policy folder can be changed by non-administrators.
Warning: Restart Firefox to apply the updated website block.
Warning: Chromium domain limit reached (3 blocked domains and 1 allowed domain exceed Chromium's {limit}
Warning: Firefox domain limit reached (2 blocked domains exceed Firefox's {limit}
Warning: Stricter Firefox rules active (1 exception was suppressed due to conflicting blocks).
Warning: Website protection error: nftables failed
Restart Firefox to open the websites that were blocked.
{empty}"
    );
    assert_eq!(status_text(&warned, NOW), expected);
}

#[test]
fn filter_lists_line_up_with_custom_ones() {
    stop_clock(NOW);
    let built_in = filter_lists_text(&[]);
    assert_eq!(built_in.lines().count(), LISTS.len());
    assert!(!built_in.contains(" 0 "), "{built_in}");
    let custom = make!(
        CustomList, id: "my-very-long-list-id", name: "Mine", websites: ["reddit.com"],
        source_url: Some("https://a.com/x".into()), last_refreshed: Some(NOW),
    );
    let text = filter_lists_text(&[custom]);
    let lines: Vec<&str> = text.lines().skip(LISTS.len()).collect();
    let width = LISTS
        .iter()
        .map(|list| list.name.chars().count())
        .max()
        .unwrap();
    let expected = format!(
        "list:my-very-long-list-id  {:width$}  1 website  [https://a.com/x]  (refreshed 14:00)",
        "Mine"
    );
    assert_eq!(lines, ["", "Custom lists:", &expected]);
}

#[test]
fn starting_a_block_says_what_changed() {
    let ends = |minutes: Option<f64>| {
        let mut b = block("b1", "Social");
        b.active = minutes.is_some();
        b.window_end = minutes.map(|minutes| NOW + minutes * 60.0);
        b
    };
    for (before, after, asked, expected) in [
        (None, 30.0, 30, "Started “Social” for 30 min"),
        (Some(30.0), 90.0, 90, "Extended “Social” (1 h 30 min left)"),
        (
            Some(30.0),
            30.0,
            10,
            "“Social” is already active (30 min left; unchanged)",
        ),
    ] {
        let text = started_text(&ends(before), &ends(Some(after)), asked, NOW);
        assert_eq!(text, expected);
    }
}

fn event(seq: u64, name: &str) -> Event {
    Event {
        seq,
        ts: NOW,
        kind: "block_started".into(),
        title: format!("{name} is on"),
        body: "Time to focus.".into(),
        block_id: Some("b1".into()),
        block_name: Some(name.into()),
    }
}

#[test]
fn events_as_text_and_json() {
    stop_clock(NOW);
    let mut event = event(12, "Work");
    let json = event_text(&event, true).unwrap();
    assert!(!json.contains('\n'));
    assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), event);
    let start = "#12 14:00 block_started";
    let text = event_text(&event, false).unwrap();
    assert_eq!(
        text,
        format!("{start} [Work (b1)]: Work is on — Time to focus.")
    );
    (event.block_name, event.body) = (None, String::new());
    let text = event_text(&event, false).unwrap();
    assert_eq!(text, format!("{start} [b1]: Work is on"));
    event.block_id = None;
    assert_eq!(
        event_text(&event, false).unwrap(),
        format!("{start}: Work is on")
    );
}

#[test]
fn diagnostics_without_the_service() {
    let diagnostics = |logs| {
        let mut out = vec![];
        let mut cli = Cli {
            client: without_service(),
            interactive: false,
            input: &mut &b""[..],
            out: &mut out,
            err: &mut vec![],
            sync_memory: None,
        };
        cli.diagnostics(logs).unwrap();
        String::from_utf8(out).unwrap()
    };
    let text = diagnostics("stub log line");
    for expected in [
        "DeepWork diagnostics",
        &format!("OS: {}", std::env::consts::OS),
        &format!("App version: {VERSION}"),
        "Service version: unavailable",
        "Connection error:",
        "Recent service logs:\nstub log line",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    assert!(diagnostics("").contains(deepwork_core::diagnostics::platform_log_hint()));
}

#[cfg(unix)]
mod sync;
#[cfg(unix)]
mod with_service;
