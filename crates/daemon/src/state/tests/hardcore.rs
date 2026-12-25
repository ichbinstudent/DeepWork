use super::*;

const DAY_MINUTES: u32 = 24 * 60;

fn hardcore() -> BlockConfig {
    make!(BlockConfig, lock: LockKind::Hardcore, websites: ["reddit.com"], apps: ["steam"])
}

/// Whether a plan blocks the block's website and app.
#[track_caller]
fn assert_blocks(plan: &Plan, blocks: bool) {
    assert_eq!(plan.domains.contains("reddit.com"), blocks);
    let steam = plan.apps.block.iter().any(|(app, _)| app == "steam");
    assert_eq!(steam, blocks);
}

#[test]
fn hardcore_blocks() {
    let mut d = one(make!(BlockConfig, ..hardcore(), allowance_minutes: 10));
    d.ok(
        Request::set_settings(make!(Settings, block_doh: false, https_filter: false)),
        T,
    );
    assert_eq!(d.step(T).hardcore_until, 0.0);

    // At most 7 days in one go.
    d.refuse(Request::start(ID, 7 * DAY_MINUTES + 1), T, ());
    d.ok(Request::start(ID, 120), T);
    d.refuse(Request::start(ID, 7 * DAY_MINUTES), T + 60.0, ());

    // Rights stay as long as the start can be undone.
    assert_eq!(d.step(T + 1.0).hardcore_until, 0.0);
    let now = T + STRICT_UNDO_GRACE + 1.0;
    let plan = d.step(now);
    let end = T + 7200.0;
    assert_eq!(plan.hardcore_until, end);
    assert_blocks(&plan, true);
    // The VPN list comes with it, and the network protections are on
    // even though the settings say otherwise.
    assert!(plan.block_tunnels && plan.block_doh && plan.https_filter);
    assert!(plan.domains.contains("torproject.org"));
    assert!(plan.apps.block.iter().any(|(a, _)| a == "openvpn"));

    // No stopping, no unlocking, no changing the lock.
    for refused in [
        Request::stop(ID),
        Request::challenge(ID, InSession),
        Request::challenge(ID, InSettings),
        d.edit(|c| c.lock = LockKind::Strict),
    ] {
        d.refuse(refused, now + 1.0, ());
    }

    // A break unblocks websites and apps, but neither rights nor tunnels.
    d.ok(Request::take_break(ID, 5), now + 2.0);
    let plan = d.step(now + 3.0);
    assert_eq!(plan.hardcore_until, end);
    assert!(plan.block_tunnels && !plan.block_doh && !plan.https_filter);
    assert!(plan.domains.is_empty() && plan.apps.block.is_empty());

    // Over: everything comes back.
    let plan = d.step(end + 60.0);
    assert_eq!(plan.hardcore_until, 0.0);
    assert!(!plan.block_tunnels);
}

#[test]
fn hardcore_blocks_together_stop_after_7_days() {
    let mut d = Daemon::fresh();
    let [a, b, c] = [(); 3].map(|()| d.id(Request::create(hardcore()), T));
    d.ok(Request::start(a, 6 * DAY_MINUTES), T);
    let armed = T + STRICT_UNDO_GRACE;
    let fifth = T + 5.0 * DAY;
    tick_through(&mut d, armed, fifth);
    // A second hardcore block continues the stretch: 7 days from `armed`.
    d.refuse(Request::start(&b, 3 * DAY_MINUTES), fifth, "at most 7 days");
    d.ok(Request::start(&b, 2 * DAY_MINUTES), fifth);
    let end = T + 7.0 * DAY;
    let plan = tick_through(&mut d, fifth + STRICT_UNDO_GRACE, end - 60.0);
    assert_eq!(plan.hardcore_until, end);
    let over = armed + 7.0 * DAY + 600.0;
    assert_eq!(tick_through(&mut d, end - 60.0, over).hardcore_until, 0.0);

    // Right after, a third one can't take the rights away again...
    d.refuse(Request::start(&c, DAY_MINUTES), over, "back for an hour");
    // ...but once they've been back for an hour, it can.
    let later = over + HARDCORE_BREAK;
    tick_through(&mut d, over, later);
    d.ok(Request::start(&c, DAY_MINUTES), later);
    let plan = d.step(later + STRICT_UNDO_GRACE + 1.0);
    assert_eq!(plan.hardcore_until, later + DAY);
}

/// However hardcore windows are chained (here: a session longer than
/// allowed, as a schedule could make it), rights come back after 7 days.
#[test]
fn hardcore_rights_come_back_after_7_days() {
    let mut d = one(hardcore());
    let end = T + 10.0 * DAY;
    (d.rt().session_start, d.rt().session_until) = (T, end);
    let (sixth, seventh) = (T + 6.0 * DAY, T + 7.0 * DAY);
    assert_eq!(tick_through(&mut d, T, sixth).hardcore_until, seventh);
    let plan = tick_through(&mut d, sixth, seventh + 60.0);
    assert_eq!(plan.hardcore_until, 0.0, "rights are back");
    assert!(plan.block_tunnels, "the block itself goes on");
    assert!(d.event("hardcore_break").ts >= seventh);
    let plan = tick_through(&mut d, seventh + 60.0, seventh + 3000.0);
    assert_eq!(plan.hardcore_until, 0.0, "for an hour");
    let back = seventh + 60.0 + HARDCORE_BREAK;
    let plan = tick_through(&mut d, seventh + 3000.0, back);
    assert_eq!(plan.hardcore_until, end, "then hardcore again");
    // The stretch survives a restart of the service.
    let mut restarted = d.restarted("boot-1");
    assert_eq!(restarted.step(back + 60.0).hardcore_until, end);
    assert_eq!(restarted.p.hardcore_since, d.p.hardcore_since);
}

/// An unlocked block running for 30 days can't be made hardcore: that
/// would keep administrator rights away for longer than 7 days.
#[test]
fn long_sessions_cant_become_hardcore() {
    let mut d = one(with_lock(hardcore(), LockKind::None));
    let harder = d.edit(|c| c.lock = LockKind::Hardcore);
    d.ok(Request::start(ID, 30 * DAY_MINUTES), T);
    d.refuse(harder.clone(), T + 60.0, "at most 7 days");
    assert_eq!(d.cfg().lock, LockKind::None);

    d.refuse(Request::stop(ID), T + 120.0, Cooldown);
    d.ok(Request::stop(ID), T + 120.0 + EXIT_COOLDOWN_SECONDS);
    d.ok(Request::start(ID, 120), T + 180.0);
    d.ok(harder, T + 240.0);
    // Once hardcore, adding to it is fine.
    d.ok(d.edit(|c| c.apps.push("lutris".into())), T + 300.0);
}

#[test]
fn hardcore_schedules_leave_time_free() {
    let week = |from, to| {
        Request::create(make!(
            BlockConfig, ..hardcore(), schedule: [[from, to]], schedule_enabled: true,
        ))
    };
    let mut d = Daemon::fresh();
    d.refuse(week(0, WEEK_MINUTES), T, "leave some time free");
    // Fine alone, but not together with a block covering the rest.
    d.ok(week(0, 5000), T);
    d.refuse(week(5000, WEEK_MINUTES), T, ());
    d.ok(week(5000, WEEK_MINUTES - 30), T);
    // Strict blocks may cover the whole week.
    let whole = make!(
        BlockConfig, ..with_lock(hardcore(), LockKind::Strict),
        schedule: [[0, WEEK_MINUTES]], schedule_enabled: true,
    );
    d.ok(Request::create(whole), T);
}
