use super::clock::CLOCK_SKEW_THRESHOLD;
use super::locks::{
    CHALLENGE_MIN_INTERVAL, FIRST_GUESS_WAIT, FREE_GUESSES, MAX_CHALLENGE_REQUESTS, MAX_GUESS_WAIT,
    RANDOM_CHALLENGE_TTL, RANDOM_FREE_ATTEMPTS,
};
use super::plan::visit_effective_websites;
use super::*;

use crate::webfilter::{BlockMeta, SiteBlockEvent};
use deepwork_core::format_time;
use deepwork_core::model::{
    AppMode, BlockConfig, COOLDOWN_CLAIM_WINDOW, DAY, EXIT_COOLDOWN_GRACE, EXIT_COOLDOWN_SECONDS,
    ExitCooldownAction, HARDCORE_BREAK, HARDCORE_LIST, LockKind, SESSION_UNLOCK_GRACE,
    SETTINGS_UNLOCK_GRACE as UNLOCK_GRACE, STRICT_UNDO_GRACE, UnlockScope, WEEK_MINUTES,
    WebsiteMode, minute_of_week_in, random_text, system_zone, today_key,
};
use deepwork_core::protocol::{
    EXPORT_FORMAT_VERSION, ExportBlock, ExportBundle, ImportMode, ImportReport, Request, Status,
};

mod blocks;
mod breaks;
mod clock;
mod config_io;
mod custom_lists;
mod extension;
mod freeze_schedule;
mod hardcore;
mod locks;
mod plan;
mod sessions;
mod stats_events;
mod status;
mod usage_limits;
mod warnings;

const T: f64 = 1_800_000_000.0;

impl Daemon {
    /// A service that can do everything, after a start of the computer.
    pub(crate) fn booted(boot_id: &str, saved: Persisted) -> Self {
        Self::new(saved, boot_id.into(), Capabilities::all("test"))
    }

    /// The same without any data.
    pub(crate) fn fresh() -> Self {
        Self::booted("boot-1", Default::default())
    }
}

fn daemon_with(cfg: BlockConfig, password: Option<&str>) -> (Daemon, String) {
    let mut d = Daemon::fresh();
    let r = d.handle(
        Request::CreateBlock {
            config: cfg,
            password: password.map(Into::into),
        },
        T,
    );
    assert!(r.ok, "{:?}", r.error);
    let id = r.data.as_str().unwrap().to_string();
    (d, id)
}

/// A password and a wrong guess, generated so that no password is
/// written into the code.
fn test_password() -> (String, String) {
    let password = random_text(12);
    let wrong = password[1..].to_string();
    (password, wrong)
}

fn sites() -> BlockConfig {
    make!(BlockConfig, name: "Social", websites: ["reddit.com"])
}

/// Tick every half hour from `from` to `to`, like the service does
/// every second; returns the last plan.
fn tick_through(d: &mut Daemon, from: f64, to: f64) -> Arc<Plan> {
    let mut t = from;
    let mut plan = d.tick(t, 1.0, 1.0);
    while t < to {
        t = (t + 1800.0).min(to);
        plan = d.tick(t, 1.0, 1.0);
    }
    plan
}

/// A schedule window from one hour before `T` to one hour after.
fn window_around_t() -> Vec<[u32; 2]> {
    let m = deepwork_core::model::minute_of_week(T) as u32;
    assert!(m >= 60 && m + 60 <= deepwork_core::model::WEEK_MINUTES);
    vec![[m - 60, m + 60]]
}

fn pomodoro_block(cfg: BlockConfig) -> BlockConfig {
    make!(BlockConfig, ..cfg, break_every: 25, break_length: 5, lock: LockKind::Strict)
}

fn warning_events(d: &Daemon) -> Vec<&Event> {
    d.events
        .iter()
        .filter(|e| e.kind == "block_warning")
        .collect()
}

fn freeze_warning_events(d: &Daemon) -> Vec<&Event> {
    d.events
        .iter()
        .filter(|e| e.kind == "freeze_warning")
        .collect()
}
