use super::*;
use crate::announce::capture_announcements;
use crate::dialogs;
use crate::util::tests::{Find, pump_events, run_on_gtk_thread, wait_for};
use crate::window::tests::{TestCtx, running, test_ctx};
use deepwork_core::testing::{rows, stop_clock};

const T: f64 = 1_800_000_000.0;

fn focus_block(lock: LockKind) -> BlockStatus {
    let mut block = running("b1", "Deep Focus");
    (block.window_end, block.session_until) = (Some(T + 5000.0), T + 5000.0);
    block.config_mut().lock = lock;
    block.config_mut().cooldown_minutes = 5;
    block
}

/// The dialog at `at` seconds with this block: its countdown, the buttons that
/// can be pressed, and what is announced then. "!" marks what is urgent.
fn look(ctx: &TestCtx, version: u64, block: &BlockStatus, at: f64) -> [String; 3] {
    stop_clock(T + at);
    let start = std::time::Instant::now();
    let heard = capture_announcements(|| {
        if ctx.window.visible_dialog().is_none() {
            dialogs::confirm_stop(ctx, block);
        }
        ctx.store.show(version, [block.clone()]);
        wait_for(|| start.elapsed() > TICK + Duration::from_millis(50));
    });
    let dialog = ctx.dialog();
    let mut countdown = String::new();
    let label = |l: &gtk::Label| l.has_css_class("duration-big") && l.get_visible();
    if let Some(label) = dialog.find(label) {
        countdown = label.label().into();
    }
    let mut buttons = dialog.all::<gtk::Button>();
    buttons.retain(|b| b.has_css_class("pill") && b.get_visible() && b.is_sensitive());
    let buttons: Vec<_> = buttons.iter().filter_map(|b| b.label()).collect();
    let heard = heard
        .iter()
        .filter(|a| !a.message.contains("session history"));
    let heard = heard.map(|a| {
        let mark = if a.priority == Priority::High {
            "!"
        } else {
            ""
        };
        format!("{mark}{}", a.message)
    });
    [
        countdown,
        buttons.join(", "),
        heard.collect::<Vec<_>>().join(" / "),
    ]
}

#[test]
fn an_exit_cooldown_counts_down_and_says_each_step_once() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        let mut block = focus_block(LockKind::None);
        block.exit_cooldown_until = T + 30.0;
        block.exit_cooldown_action = Some(ExitCooldownAction::Stop);
        let ctx = test_ctx([block.clone()]);
        ctx.open();
        // When the cooldown is over, and the time.
        let table = rows(
            "30  | 0    | 30s     | Keep Running                           | Exit cooldown started. Wait 30 seconds before confirming.
             30  | 1    | 29s     | Keep Running                           |
             30  | 45   | Ready   | Extend 1 min, Keep Running, Stop Block | You can now stop the block, or keep it running. Window expires in 45s. You can select Stop Block or extend by 1 minute.
             30  | 69.9 | Ready   | Extend 1 min, Keep Running, Stop Block |
             30  | 70   | Ready   | Extend 1 min, Keep Running, Stop Block | !Ready window expires in 20s. Select Stop Block or Extend 1 min.
             30  | 80   | Ready   | Extend 1 min, Keep Running, Stop Block |
             30  | 91   | Expired | Restart Cooldown, Keep Running         | !Ready window expired. Select Restart Cooldown to start a new 30-second cooldown, or Keep Running.
             0   | 92   | Expired | Restart Cooldown, Keep Running         |
             122 | 93   | 29s     | Keep Running                           | Exit cooldown started. Wait 29 seconds before confirming.
             122 | 94   | 28s     | Keep Running                           |",
        );
        for (version, [until, at, countdown, buttons, said]) in (2..).zip(table) {
            let until: f64 = until.parse().unwrap();
            block.exit_cooldown_until = if until > 0.0 { T + until } else { 0.0 };
            let seen = look(&ctx, version, &block, at.parse().unwrap());
            assert_eq!(seen, [countdown, buttons, said], "at {at}");
        }
    });
}

#[test]
fn the_start_of_a_strict_block_can_be_undone_for_a_while() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        let mut block = focus_block(LockKind::Strict);
        block.undo_grace_until = T + 60.0;
        let ctx = test_ctx([block.clone()]);
        ctx.open();
        dialogs::confirm_stop(&ctx, &block);
        let table = rows(
            "17.7 | 43s    | Keep Running, Undo Start |
             39.9 | 21s    | Keep Running, Undo Start |
             40   | 20s    | Keep Running, Undo Start | !Undo grace period expires in 20 seconds.
             50   | 10s    | Keep Running, Undo Start |
             60   | Locked | Keep Running             | !Undo grace period ended. This block is now locked.
             61   | Locked | Keep Running             |",
        );
        for (version, [at, countdown, buttons, said]) in (2..).zip(table) {
            let seen = look(&ctx, version, &block, at.parse().unwrap());
            assert_eq!(seen, [countdown, buttons, said], "at {at}");
        }
        assert!(
            ctx.dialog()
                .says("The undo grace period ended. This block is now locked until it ends.")
        );
        for (left, lock, text) in [
            (
                42.3,
                LockKind::Strict,
                "You have 43 seconds left to undo before the strict lock engages.",
            ),
            (
                0.2,
                LockKind::Hardcore,
                "You have 1 second left to undo before the hardcore lock engages.",
            ),
        ] {
            assert_eq!(describe_undo(T + left, T, lock).detail, text);
        }
        assert_eq!(
            describe_undo(0.0, T, LockKind::Strict).phase,
            Phase::Expired
        );
    });
}

#[test]
fn a_cooldown_unlock_counts_down_and_says_each_step_once() {
    run_on_gtk_thread(|| {
        stop_clock(T);
        let mut block = focus_block(LockKind::Cooldown);
        (block.locked, block.session_locked) = (true, true);
        let ctx = test_ctx([block.clone()]);
        ctx.open();
        dialogs::unlock(&ctx, &block);
        // When the cooldown ends, the end of the time to confirm, whether that
        // can be extended, and the time. The service can be late with the second.
        let table = rows(
            "0   | 0   |     | 0     |      | Start Cooldown                                        |
             300 | 0   |     | 1     | 04:59 | Cancel Cooldown                                       | Cooldown started for “Deep Focus”. Ready to unlock at {300}.
             300 | 0   |     | 2     | 04:58 | Cancel Cooldown                                       |
             300 | 0   |     | 300   | 05:00 | Confirm Session Unlock, Cancel Cooldown               | Cooldown finished for “Deep Focus”. You have 5m to confirm unlocking the running session.
             300 | 600 | yes | 301   | 04:59 | Confirm Session Unlock, Extend 5 min, Cancel Cooldown |
             300 | 600 | yes | 539.5 | 01:01 | Confirm Session Unlock, Extend 5 min, Cancel Cooldown |
             300 | 600 | yes | 540   | 01:00 | Confirm Session Unlock, Extend 5 min, Cancel Cooldown | !Unlock claim window for “Deep Focus” expires in 1m. Select Confirm Session Unlock or Extend 5 min.
             300 | 600 |     | 590   | 00:10 | Confirm Session Unlock, Cancel Cooldown               |
             0   | 0   |     | 601   |      | Start Cooldown                                        | !Unlock claim window expired for “Deep Focus”. Start a new cooldown to unlock.
             0   | 0   |     | 602   |      | Start Cooldown                                        |",
        );
        let time = |text: &str| {
            text.parse()
                .map_or(0.0, |s: f64| if s > 0.0 { T + s } else { 0.0 })
        };
        for (version, [end, claim, extends, at, countdown, buttons, said]) in (2..).zip(table) {
            (block.cooldown_unlock_at, block.cooldown_claim_until) = (time(end), time(claim));
            block.cooldown_can_extend = extends == "yes";
            let seen = look(&ctx, version, &block, at.parse().unwrap());
            let said = said.replace("{300}", &format_time(T + 300.0));
            assert_eq!(
                seen,
                [countdown.to_string(), buttons.to_string(), said],
                "at {at}"
            );
        }
        // The next dialog says it again.
        ctx.dialog().force_close();
        wait_for(|| ctx.window.visible_dialog().is_none());
        pump_events();
        dialogs::unlock(&ctx, &block);
        block.cooldown_unlock_at = T + 900.0;
        let [_, _, said] = look(&ctx, 20, &block, 603.0);
        assert!(said.starts_with("Cooldown started"));
    });
}

#[test]
fn says_whether_the_time_to_confirm_can_be_extended() {
    let mut block = focus_block(LockKind::Cooldown);
    block.cooldown_claim_until = T + 300.0;
    let long =
        "Cooldown finished for “Deep Focus”. You have 5m to confirm unlocking the running session";
    let short =
        "Unlock claim window for “Deep Focus” expires in 45s. Select Confirm Session Unlock";
    for (left, extends, said) in [
        (300.0, true, format!("{long} or extend by 5 minutes.")),
        (300.0, false, format!("{long}.")),
        (45.0, true, format!("{short} or Extend 5 min.")),
        (45.0, false, format!("{short}.")),
    ] {
        block.cooldown_can_extend = extends;
        let now = block.cooldown_claim_until - left;
        let (_, view) = describe_unlock(&block, UnlockScope::Session, now, true);
        assert_eq!(view.announcement, said);
    }
}

#[test]
fn says_what_stays_locked_until_it_is_unlocked() {
    let (session, settings) = (UnlockScope::Session, UnlockScope::Settings);
    for (active, scope, unlock_at, claim_until, expired, texts) in [
        (
            true,
            session,
            0.0,
            0.0,
            false,
            [
                "To unlock the running session for “Deep Focus” for 5 minutes, start a 5-minute",
                "Full blocking stays active until",
            ],
        ),
        (
            false,
            settings,
            0.0,
            0.0,
            false,
            [
                "for “Deep Focus” for 15 minutes, start a 5-minute",
                "Settings stay locked until",
            ],
        ),
        (
            true,
            session,
            0.0,
            0.0,
            true,
            [
                "The 5-minute claim window for “Deep Focus” expired.",
                "Start a new 5-minute",
            ],
        ),
        (
            true,
            session,
            60.0,
            0.0,
            false,
            [
                "Blocking stays active while",
                "5 minutes to confirm unlocking the running session",
            ],
        ),
        (
            false,
            settings,
            60.0,
            0.0,
            false,
            ["Settings stay locked while", "for 15 minutes."],
        ),
        (
            true,
            session,
            0.0,
            60.0,
            false,
            [
                "The cooldown for “Deep Focus” has finished.",
                "or cancel to stay focused.",
            ],
        ),
        (
            false,
            settings,
            0.0,
            60.0,
            false,
            [
                "Confirm now to unlock",
                "or cancel to keep settings locked.",
            ],
        ),
    ] {
        let mut block = focus_block(LockKind::Cooldown);
        block.active = active;
        let time = |seconds| if seconds > 0.0 { T + seconds } else { 0.0 };
        (block.cooldown_unlock_at, block.cooldown_claim_until) =
            (time(unlock_at), time(claim_until));
        let (text, _) = describe_unlock(&block, scope, T, expired);
        assert!(texts.iter().all(|t| text.contains(t)), "{text}");
    }
}

#[test]
fn formats_short_times() {
    for (seconds, text) in [
        (270.0, "4m 30s"),
        (300.0, "5m"),
        (45.0, "45s"),
        (59.2, "1m"),
    ] {
        assert_eq!(format_minutes(seconds), text);
    }
}
