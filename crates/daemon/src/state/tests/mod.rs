use super::clock::CLOCK_SKEW_THRESHOLD;
use super::locks::{
    CHALLENGE_MIN_INTERVAL, FIRST_GUESS_WAIT, FREE_GUESSES, MAX_CHALLENGE_REQUESTS, MAX_GUESS_WAIT,
    RANDOM_CHALLENGE_TTL, RANDOM_FREE_ATTEMPTS,
};
use super::*;
use ErrorCode::{Cooldown, InvalidInput, Locked, NotFound, Unsupported};
use UnlockScope::{Session as InSession, Settings as InSettings};

use crate::webfilter::{BlockMeta, SiteBlockEvent};
use deepwork_core::format_time;
use deepwork_core::model::{
    AppMode, BlockConfig, BlockRuntime, COOLDOWN_CLAIM_WINDOW, DAY, EXIT_COOLDOWN_GRACE,
    EXIT_COOLDOWN_SECONDS, ExitCooldownAction, HARDCORE_BREAK, HARDCORE_LIST, LockKind,
    SESSION_UNLOCK_GRACE, SETTINGS_UNLOCK_GRACE as UNLOCK_GRACE, STRICT_UNDO_GRACE, UnlockScope,
    WEEK_MINUTES, WebsiteMode, minute_of_week, random_text, system_zone, today_key,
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
mod sync;
mod usage_limits;
mod warnings;

const T: f64 = 1_800_000_000.0;

/// The ID of the block of [`one`].
const ID: &str = "the-block";

/// A service with one block.
fn one(config: BlockConfig) -> Daemon {
    let (mut d, _) = daemon(config);
    d.p.blocks[0].id = ID.into();
    d
}

/// The same for a block with a password, which is returned with a wrong one.
fn one_with_password(config: BlockConfig) -> (Daemon, String, String) {
    let (password, wrong) = test_password();
    let config = make!(BlockConfig, ..config, lock: LockKind::Password);
    let (mut d, _) = daemon_with(config, Some(&password));
    d.p.blocks[0].id = ID.into();
    (d, password, wrong)
}

/// What `get` returns in a time zone.
fn in_zone<T>(zone: &TimeZone, get: impl FnOnce() -> T) -> T {
    pin_zone(zone.clone());
    let got = get();
    pin_zone(system_zone());
    got
}

/// A zone five hours east of the computer's.
fn east() -> TimeZone {
    fixed_zone(utc_offset(&system_zone(), T) + 5 * 3600)
}

/// A window from some minutes after `T` to others.
fn window_in(zone: &TimeZone, from: i32, to: i32) -> Vec<[u32; 2]> {
    let now = in_zone(zone, || minute_of_week(T)) as i32;
    assert!(now + from >= 0 && now + to <= WEEK_MINUTES as i32);
    vec![[from, to].map(|minute| (now + minute) as u32)]
}

/// The start of [`weekly`]'s window: 2026-11-11 12:00 UTC, far from any change
/// between summer and winter time.
const START: f64 = 1_794_398_400.0;

/// A block that is planned for an hour each week.
fn weekly(lock: LockKind) -> BlockConfig {
    let minute = minute_of_week(START) as u32;
    make!(
        BlockConfig, ..sites(), schedule: [[minute, minute + 60]], schedule_enabled: true,
        lock: lock, random_length: 24, cooldown_minutes: 5,
    )
}

impl Daemon {
    /// A service that can do everything, after a start of the computer.
    pub(crate) fn booted(boot_id: &str, saved: Persisted) -> Self {
        Self::new(saved, boot_id.into(), Capabilities::all("test"))
    }

    /// The same without any data.
    pub(crate) fn fresh() -> Self {
        Self::booted("boot-1", Default::default())
    }

    /// The answer to a request that has to succeed.
    #[track_caller]
    pub(crate) fn ok(&mut self, req: Request, now: f64) -> serde_json::Value {
        let r = self.handle(req, now);
        assert!(r.ok, "{:?}", r.error);
        r.data
    }

    /// The same for an answer that is a text, such as a new block's ID.
    #[track_caller]
    pub(crate) fn id(&mut self, req: Request, now: f64) -> String {
        self.ok(req, now).as_str().unwrap().to_string()
    }

    /// Sends a request that has to be refused for `reason`: an error code, a
    /// part of the message, or both. Returns the message.
    #[track_caller]
    pub(crate) fn refuse(&mut self, req: Request, now: f64, reason: impl Reason) -> String {
        let r = self.handle(req, now);
        assert!(!r.ok, "was not refused");
        let error = r.error.unwrap_or_default();
        reason.check(r.error_code, &error);
        error
    }

    /// The service after a restart, possibly of the computer.
    fn restarted(&self, boot_id: &str) -> Self {
        let saved = serde_json::to_string(&self.p).unwrap();
        Self::booted(boot_id, serde_json::from_str(&saved).unwrap())
    }

    /// A tick in which the clock moves by `skew` within a second; returns the
    /// time then.
    fn jump(&mut self, now: f64, skew: f64) -> f64 {
        self.tick(now + 1.0 + skew, 1.0 + skew, 1.0);
        now + 1.0 + skew
    }

    /// How many events of a kind there were.
    fn count(&self, kind: &str) -> usize {
        self.events
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    }

    /// The last event of a kind.
    fn event(&self, kind: &str) -> &Event {
        self.events
            .iter()
            .rfind(|event| event.kind == kind)
            .unwrap()
    }

    /// Starts the countdown of the first block; returns when it's over.
    #[track_caller]
    fn count_down(&mut self, now: f64) -> f64 {
        let id = self.p.blocks[0].id.clone();
        self.ok(Request::cooldown(id), now).as_f64().unwrap()
    }

    /// The answer in the time zone of the test instead of the computer's.
    fn in_zone(&mut self, req: Request, now: f64) -> deepwork_core::protocol::Response {
        serde_json::from_slice(&self.handle_prehashed(req, None, now)).unwrap()
    }

    /// The kinds of the events since the last call.
    fn new_events(&mut self) -> Vec<String> {
        self.events.drain(..).map(|event| event.kind).collect()
    }

    /// The settings of the first block.
    fn cfg(&self) -> &BlockConfig {
        &self.p.blocks[0].config
    }

    /// The state of the first block.
    fn rt(&mut self) -> &mut BlockRuntime {
        &mut self.p.blocks[0].rt
    }

    /// A request to change the first block.
    fn edit(&self, change: impl FnOnce(&mut BlockConfig)) -> Request {
        let mut config = self.cfg().clone();
        change(&mut config);
        Request::update(&self.p.blocks[0].id, config)
    }

    /// A request to change the settings of the app.
    fn set(&self, change: impl FnOnce(&mut Settings)) -> Request {
        let mut settings = self.p.settings.clone();
        change(&mut settings);
        Request::set_settings(settings)
    }

    /// Unlocks the first block by typing its random text; returns the time then.
    #[track_caller]
    fn type_text(&mut self, scope: UnlockScope, now: f64) -> f64 {
        let id = self.p.blocks[0].id.clone();
        let text = self.id(Request::challenge(&id, scope), now);
        let done = now + min_typing_seconds(text.chars().count()) + 1.0;
        self.ok(Request::unlock(id, text, scope), done);
        done
    }

    /// A backup with the settings of the service and these blocks.
    fn backup_of(&self, blocks: impl Into<Vec<ExportBlock>>) -> ExportBundle {
        make!(
            ExportBundle, format_version: EXPORT_FORMAT_VERSION, blocks: blocks.into(),
            settings: self.p.settings.clone(),
        )
    }

    /// The same with the first block after a change.
    fn backup(&self, change: impl FnOnce(&mut BlockConfig)) -> ExportBundle {
        let mut config = self.cfg().clone();
        change(&mut config);
        self.backup_of([exported(&self.p.blocks[0].id, config)])
    }

    pub(crate) fn step(&mut self, now: f64) -> Arc<Plan> {
        self.tick(now, 1.0, 1.0)
    }

    pub(crate) fn status(&self, now: f64) -> Status {
        self.pin();
        self.status_for(now, None)
    }

    /// The first block as the app sees it.
    pub(crate) fn block(&self, now: f64) -> deepwork_core::protocol::BlockStatus {
        self.status(now).blocks.swap_remove(0)
    }
}

pub(crate) trait Reason {
    fn check(&self, code: Option<ErrorCode>, error: &str);
}

impl Reason for () {
    fn check(&self, _: Option<ErrorCode>, _: &str) {}
}

impl Reason for ErrorCode {
    #[track_caller]
    fn check(&self, code: Option<ErrorCode>, error: &str) {
        assert_eq!(code, Some(*self), "{error}");
    }
}

impl Reason for &str {
    #[track_caller]
    fn check(&self, _: Option<ErrorCode>, error: &str) {
        assert!(error.contains(self), "{error}");
    }
}

impl Reason for (ErrorCode, &str) {
    #[track_caller]
    fn check(&self, code: Option<ErrorCode>, error: &str) {
        self.0.check(code, error);
        self.1.check(code, error);
    }
}

fn daemon(cfg: BlockConfig) -> (Daemon, String) {
    daemon_with(cfg, None)
}

fn daemon_with(cfg: BlockConfig, password: Option<&str>) -> (Daemon, String) {
    let mut d = Daemon::fresh();
    let r = d.ok(
        Request::CreateBlock {
            config: cfg,
            password: password.map(Into::into),
        },
        T,
    );
    let id = r.as_str().unwrap().to_string();
    (d, id)
}

fn exported(id: impl Into<String>, config: BlockConfig) -> ExportBlock {
    ExportBlock {
        id: Some(id.into()),
        config,
        had_password: false,
    }
}

/// A block in a backup without its ID.
fn unknown(config: BlockConfig) -> ExportBlock {
    let had_password = config.lock == LockKind::Password;
    ExportBlock {
        id: None,
        config,
        had_password,
    }
}

/// Adds a backup to what the service has.
fn merge(bundle: ExportBundle) -> Request {
    Request::import(bundle, ImportMode::Merge, true)
}

/// Replaces everything with a backup.
fn replace(bundle: ExportBundle) -> Request {
    Request::import(bundle, ImportMode::Replace, true)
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

/// A block whose apps and websites may be used for some minutes a day.
fn limited(config: BlockConfig, minutes: u32) -> BlockConfig {
    make!(BlockConfig, ..config, usage_limit_enabled: true, usage_limit_minutes: minutes)
}

fn with_lock(config: BlockConfig, lock: LockKind) -> BlockConfig {
    make!(BlockConfig, ..config, lock: lock)
}

fn counted<const N: usize>(counts: [(&str, u32); N]) -> BTreeMap<String, u32> {
    counts.map(|(name, n)| (name.into(), n)).into()
}

/// Checks that two times are the same.
#[track_caller]
fn near(time: f64, expected: f64) {
    assert!(
        (time - expected).abs() < 1e-3,
        "{:.3} s off",
        time - expected
    );
}

/// Tick every half hour from `from` to `to`, like the service does
/// every second; returns the last plan.
fn tick_through(d: &mut Daemon, from: f64, to: f64) -> Arc<Plan> {
    let mut t = from;
    let mut plan = d.step(t);
    while t < to {
        t = (t + 1800.0).min(to);
        plan = d.step(t);
    }
    plan
}

/// A schedule window from one hour before `T` to one hour after.
fn window_around_t() -> Vec<[u32; 2]> {
    let m = minute_of_week(T) as u32;
    assert!(m >= 60 && m + 60 <= WEEK_MINUTES);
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
