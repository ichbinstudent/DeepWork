//! What the Focus ("dashboard") page shows, worked out from the service's status.

use std::collections::BTreeSet;
use std::sync::Arc;

use deepwork_core::lists::TargetOs;
use deepwork_core::model::{BlockConfig, domain_matches_set};
use deepwork_core::protocol::{BlockStatus, Capabilities, CooldownPhase, Status};
use deepwork_core::{format_clock, format_time};

use crate::pages::settings::{browser_protection_display, extension_status_display};
use crate::util::{
    all_apps_but, all_websites_but, plural, schedule_paused_pill_text, short_duration,
    usage_quota_label,
};
use crate::widgets::ring::{RingColor, RingMode};

/// Whether `query` is part of a block's name, websites, apps, or the names of
/// its filter lists, in any case.
pub(crate) fn block_matches_search(config: &BlockConfig, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let found = |text: &str| text.to_lowercase().contains(&query);
    found(&config.name)
        || config.websites.iter().chain(&config.apps).any(|t| found(t))
        || config.effective_lists().iter().any(|l| found(l.name))
}

/// How much of the current break is left. The service only says when a manual
/// break ends, so its length is what was left when it was first seen.
#[derive(Default)]
pub(crate) struct BreakRing {
    until: Option<f64>,
    duration: f64,
}

impl BreakRing {
    /// When the first of the breaks ends, and the part of it that is left.
    pub fn progress(&mut self, active: &[&BlockStatus], now: f64) -> (f64, f64) {
        let breaks = active.iter().map(|b| {
            if b.paused {
                (b.pause_until, 0.0)
            } else if let Some(detail) = b.pomodoro_detail {
                (
                    now + detail.seconds_until_switch,
                    detail.break_total_seconds,
                )
            } else {
                let left = b.pomodoro.map_or(0.0, |(_, left)| left);
                (now + left, f64::from(b.config.break_length) * 60.0)
            }
        });
        let Some((until, total)) = breaks.min_by(|a, b| a.0.total_cmp(&b.0)) else {
            *self = Self::default();
            return (now, 0.0);
        };
        let left = (until - now).max(0.0);
        let same = self.until.is_some_and(|prev| (prev - until).abs() <= 2.0);
        self.duration = match total {
            total if total > 0.0 => total.max(left),
            _ if same => self.duration.max(left),
            _ => left,
        };
        self.until = Some(until);
        let fraction = if left > 0.0 {
            left / self.duration
        } else {
            0.0
        };
        (until, fraction)
    }
}

pub(crate) fn cooldown_phase(b: &BlockStatus, now: f64) -> u8 {
    match b.cooldown_phase(now) {
        CooldownPhase::Claimable { .. } => 2,
        CooldownPhase::Pending { .. } => 1,
        CooldownPhase::Idle => 0,
    }
}

/// The parts of a block's status that its row depends on.
#[derive(PartialEq)]
struct RowKey {
    id: String,
    flags: [bool; 12],
    cooldown_phase: u8,
    schedule_paused_until: i64,
    next_starts: [Option<i64>; 2],
    upcoming_sessions: Vec<[i64; 2]>,
    usage_label: Option<String>,
}

impl RowKey {
    fn new(b: &BlockStatus, now: f64) -> Self {
        let seconds = |time: f64| time.round() as i64;
        Self {
            id: b.id.clone(),
            flags: [
                b.active,
                b.session_locked,
                b.settings_locked,
                b.commitment_locked,
                b.undo_grace_until > now,
                b.on_break,
                b.paused,
                b.allowance_left >= 60.0,
                b.break_cooldown_until > now,
                b.protected,
                b.usage_metering,
                b.usage_exhausted,
            ],
            cooldown_phase: cooldown_phase(b, now),
            schedule_paused_until: match b.schedule_paused_until {
                until if until > now => seconds(until),
                _ => 0,
            },
            next_starts: [b.next_sched_start, b.next_weekly_start].map(|t| t.map(seconds)),
            upcoming_sessions: b.upcoming_sessions.iter().map(|s| s.map(seconds)).collect(),
            usage_label: usage_quota_label(b),
        }
    }
}

/// Tells when the rows of the page need to be built again.
#[derive(Default)]
pub(crate) struct DashboardSig(Option<(u64, Vec<Arc<BlockConfig>>, Vec<RowKey>)>);

impl DashboardSig {
    pub(crate) fn changed(&mut self, status: &Status, now: f64) -> bool {
        let blocks = status.blocks.iter();
        // A service from before there were config versions says 0.
        let legacy = blocks.clone().filter(|_| status.config_version == 0);
        let sig = Some((
            status.config_version,
            legacy.map(|b| b.config.clone()).collect(),
            blocks.map(|b| RowKey::new(b, now)).collect(),
        ));
        let changed = self.0 != sig;
        self.0 = sig;
        changed
    }
}

/// How many websites and apps the running blocks block, or let through.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(crate) struct EnforcingCounts {
    pub sites: usize,
    pub allowed_sites: Option<usize>,
    pub apps: usize,
    pub allowed_apps: Option<usize>,
}

/// The last counts, kept while the same version of the same blocks runs.
#[derive(Default)]
pub(crate) struct EnforcingCountsCache(Option<(u64, Vec<String>, EnforcingCounts)>);

impl EnforcingCountsCache {
    /// Version 0 is from a service without versions, and not kept.
    pub(crate) fn get_or_compute(
        &mut self,
        version: u64,
        enforcing: &[&BlockStatus],
    ) -> EnforcingCounts {
        let ids: Vec<_> = enforcing.iter().map(|b| b.id.clone()).collect();
        if let Some((kept_version, kept_ids, counts)) = &self.0
            && version != 0
            && (*kept_version, kept_ids) == (version, &ids)
        {
            return *counts;
        }
        let counts = compute_enforcing_counts(version, enforcing);
        self.0 = Some((version, ids, counts));
        counts
    }
}

pub(crate) fn compute_enforcing_counts(
    version: u64,
    enforcing: &[&BlockStatus],
) -> EnforcingCounts {
    if let [b] = enforcing
        && version != 0
        && b.config.allowed_websites().is_none()
        && b.config.allowed_apps().is_none()
    {
        return EnforcingCounts {
            sites: b.effective_website_count,
            apps: b.effective_app_count,
            ..Default::default()
        };
    }
    let configs = enforcing.iter().map(|b| &b.config);
    let sites = configs
        .clone()
        .flat_map(|c| c.effective_websites())
        .collect();
    let site_lists: Vec<BTreeSet<String>> = configs
        .clone()
        .filter_map(|c| Some(c.allowed_websites()?.iter().cloned().collect()))
        .collect();
    let apps = configs
        .clone()
        .flat_map(|c| c.counted_apps(TargetOs::current()));
    let blocked = configs.clone().flat_map(|c| c.effective_apps()).collect();
    let app_lists: Vec<_> = configs.clone().filter_map(|c| c.allowed_apps()).collect();
    EnforcingCounts {
        sites: BTreeSet::len(&sites),
        allowed_sites: count_allowed_sites(&sites, &site_lists),
        apps: apps.collect::<BTreeSet<_>>().len(),
        allowed_apps: count_allowed_apps(&blocked, &app_lists),
    }
}

/// How many websites every list of allowed websites has and no block blocks.
pub(crate) fn count_allowed_sites(
    blocked: &BTreeSet<String>,
    allowed: &[BTreeSet<String>],
) -> Option<usize> {
    let sites: BTreeSet<&String> = allowed.iter().flatten().collect();
    let open = |site: &&&String| {
        !domain_matches_set(site, blocked) && allowed.iter().all(|a| domain_matches_set(site, a))
    };
    (!allowed.is_empty()).then(|| sites.iter().filter(open).count())
}

/// How many apps every list of allowed apps has, in any case, and no block blocks.
pub(crate) fn count_allowed_apps(
    blocked: &BTreeSet<String>,
    allowed: &[&[String]],
) -> Option<usize> {
    let lower =
        |list: &[String]| -> BTreeSet<_> { list.iter().map(|a| a.to_lowercase()).collect() };
    let mut common = allowed.iter().map(|a| lower(a)).reduce(|a, b| &a & &b)?;
    for app in blocked {
        common.remove(&app.to_lowercase());
    }
    Some(common.len())
}

/// The hero: what is running now, with its ring and what screen readers say
/// when `state` changes.
#[derive(Clone)]
pub(crate) struct HeroState {
    pub mode: RingMode,
    pub title: &'static str,
    pub subtitle: String,
    pub fraction: f64,
    pub color: RingColor,
    pub value: String,
    pub caption: &'static str,
    pub state: String,
    pub message: String,
}

/// What the hero needs to know from earlier.
#[derive(Default)]
pub(crate) struct HeroMemory {
    pub breaks: BreakRing,
    pub counts: EnforcingCountsCache,
}

impl HeroMemory {
    /// The hero for this status: frozen, on a break, focusing, or idle.
    pub(crate) fn hero(
        &mut self,
        status: &Status,
        active: &[&BlockStatus],
        now: f64,
        focused_today: f64,
    ) -> HeroState {
        let end = |b: &BlockStatus| b.window_end.unwrap_or(0.0);
        let last = active.iter().max_by(|a, b| end(a).total_cmp(&end(b)));
        let enforcing: Vec<_> = active.iter().copied().filter(|b| b.enforcing).collect();
        if status.frozen_until <= now && last.is_some() && enforcing.is_empty() {
            return self.break_hero(active, now);
        }
        self.breaks = BreakRing::default();
        match last {
            _ if status.frozen_until > now => frozen_hero(status.frozen_until, now),
            Some(last) => {
                let counts = self
                    .counts
                    .get_or_compute(status.config_version, &enforcing);
                let locked = active.iter().any(|b| b.session_locked);
                focus_hero(status.hardcore.until > now, locked, last, counts, now)
            }
            None => idle_hero(status.blocks.is_empty(), focused_today),
        }
    }

    fn break_hero(&mut self, active: &[&BlockStatus], now: f64) -> HeroState {
        let (back, fraction) = self.breaks.progress(active, now);
        let until = format_time(back);
        HeroState {
            mode: RingMode::Break,
            title: "On a break",
            subtitle: format!("Everything is unblocked until {until}. Enjoy it."),
            fraction,
            color: RingColor::Named("green".into()),
            value: format_clock(back - now),
            caption: "BREAK",
            state: "break".into(),
            message: format!("On a break. Everything is unblocked until {until}."),
        }
    }
}

fn frozen_hero(frozen_until: f64, now: f64) -> HeroState {
    let until = format_time(frozen_until);
    HeroState {
        mode: RingMode::Frozen,
        title: "Frozen",
        subtitle: format!("Your computer stays locked until {until}."),
        fraction: 1.0,
        color: RingColor::Named("blue".into()),
        value: format_clock(frozen_until - now),
        caption: "FROZEN",
        state: format!("frozen:{until}"),
        message: format!("Frozen until {until}. Your computer stays locked."),
    }
}

fn focus_hero(
    hardcore: bool,
    locked: bool,
    last: &BlockStatus,
    counts: EnforcingCounts,
    now: f64,
) -> HeroState {
    let what = |allowed: Option<usize>, all_but: fn(usize) -> String, n, one, many| match allowed {
        Some(allowed) => Some(all_but(allowed)),
        None => (n > 0).then(|| plural(n, one, many)),
    };
    let sites = what(
        counts.allowed_sites,
        all_websites_but,
        counts.sites,
        "website",
        "websites",
    );
    let apps = what(
        counts.allowed_apps,
        all_apps_but,
        counts.apps,
        "app",
        "apps",
    );
    let what = sites
        .into_iter()
        .chain(apps)
        .collect::<Vec<_>>()
        .join(" and ");
    let end = last.window_end.unwrap_or(now);
    let start = last.window_start.unwrap_or(now);
    let until = format_time(end);
    let lock = match (hardcore, locked) {
        (true, _) => "hardcore",
        (_, true) => "locked",
        _ => "unlocked",
    };
    let suffix = |before: &str| match lock {
        "unlocked" => String::new(),
        _ => format!("{before}{lock}"),
    };
    let (seen, spoken) = (suffix(" · "), suffix(", "));
    let (subtitle, message) = if what.is_empty() {
        let on = format!("Focus mode is on until {until}");
        (format!("{on}{seen}"), format!("{on}{spoken}."))
    } else {
        let on = format!("Blocking {what} until {until}");
        (
            format!("{on}{seen}"),
            format!("Focus mode is on. {on}{spoken}."),
        )
    };
    HeroState {
        mode: RingMode::Focus,
        title: "Focus mode is on",
        subtitle,
        fraction: ((end - now) / (end - start).max(1.0)).clamp(0.0, 1.0),
        color: RingColor::Named(last.config.color.clone()),
        value: format_clock(end - now),
        caption: "REMAINING",
        state: format!("focus:{what}:{until}:{lock}"),
        message,
    }
}

fn idle_hero(no_blocks: bool, focused_today: f64) -> HeroState {
    let (title, subtitle, message) = if no_blocks {
        (
            "Welcome to DeepWork",
            "Make a block of the sites and apps that pull you away, then switch it on when you need to concentrate.",
            "No blocks running.",
        )
    } else {
        (
            "Ready to focus?",
            "Pick a block and choose how long it should run.",
            "Focus mode ended. Ready to focus.",
        )
    };
    HeroState {
        mode: RingMode::Idle,
        title,
        subtitle: subtitle.into(),
        fraction: 0.0,
        color: RingColor::Accent,
        value: short_duration(focused_today),
        caption: "FOCUSED TODAY",
        state: "idle".into(),
        message: message.into(),
    }
}

/// The block that the hero's button starts, and for how long.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QuickStartTarget {
    pub block_id: String,
    pub minutes: u32,
    pub label: String,
}

pub(crate) fn format_quick_start_duration(minutes: u32) -> String {
    let (days, hours, mins) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    let parts = [
        (days, "d"),
        (hours, "h"),
        (if days > 0 { 0 } else { mins }, "m"),
    ];
    let parts = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n}{unit}"));
    parts.collect::<Vec<_>>().join(" ")
}

/// While nothing runs: the block that was started last if it still exists, or
/// else the first one.
pub(crate) fn select_quick_start_target(
    status: &Status,
    now: f64,
    last_block_id: Option<&str>,
    minutes: u32,
) -> Option<QuickStartTarget> {
    let blocks = &status.blocks;
    if status.frozen_until > now || blocks.iter().any(|b| b.active) {
        return None;
    }
    let last = blocks.iter().find(|b| Some(b.id.as_str()) == last_block_id);
    let block = last.or(blocks.first())?;
    let duration = format_quick_start_duration(minutes);
    let label = format!("Start {} · {duration}", block.config.name);
    Some(QuickStartTarget {
        block_id: block.id.clone(),
        minutes,
        label,
    })
}

/// The first-run card about what is protected on this computer.
#[derive(Clone, PartialEq)]
pub(crate) struct ReadinessCardState {
    pub visible: bool,
    pub browser_icon: &'static str,
    pub browser_summary: String,
    pub browser_warnings: Vec<(String, String)>,
    pub extension_icon: &'static str,
    pub extension_summary: String,
    pub show_https_filter_hint: bool,
}

pub(crate) fn derive_readiness_card_state(
    dismissed: bool,
    status: &Status,
    caps: &Capabilities,
) -> ReadinessCardState {
    let browsers = browser_protection_display(&status.browser_policies, caps);
    let extension = extension_status_display(&status.extension);
    ReadinessCardState {
        visible: !dismissed && status.blocks.is_empty(),
        browser_icon: browsers.icon,
        browser_summary: browsers.summary,
        browser_warnings: browsers.warnings,
        extension_icon: extension.icon,
        extension_summary: extension.subtitle,
        show_https_filter_hint: caps.https_filter && !status.settings.https_filter,
    }
}

/// What the schedule menu of a block's row offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScheduleMenuAction {
    SkipNext,
    PauseSchedule,
    ChangePause,
    ResumeSchedule,
}

impl ScheduleMenuAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::SkipNext => "Skip next",
            Self::PauseSchedule => "Pause schedule",
            Self::ChangePause => "Change…",
            Self::ResumeSchedule => "Resume schedule",
        }
    }
}

/// The schedule menu of a block's row, and the text next to it during a pause.
pub(crate) struct ScheduleControls {
    pub paused_pill: Option<String>,
    pub label: String,
    pub tooltip: &'static str,
    pub items: [ScheduleMenuAction; 2],
}

/// `None` if the block has no schedule that is on.
pub(crate) fn derive_schedule_controls(b: &BlockStatus, now: f64) -> Option<ScheduleControls> {
    use ScheduleMenuAction::{ChangePause, PauseSchedule, ResumeSchedule, SkipNext};
    if !b.config.schedule_enabled || b.config.schedule.is_empty() {
        return None;
    }
    let paused_pill = schedule_paused_pill_text(b, now);
    let (tooltip, items) = if paused_pill.is_some() {
        (
            "Schedule paused — change or resume",
            [ChangePause, ResumeSchedule],
        )
    } else {
        let tooltip = match (b.commitment_locked, b.config.lock.is_strict()) {
            (false, _) => "Schedule actions",
            (true, true) => "Committed — starts soon and can't be paused or skipped",
            (true, false) => "Committed — unlock required to pause or skip",
        };
        (tooltip, [SkipNext, PauseSchedule])
    };
    let label = format!("Schedule for {}", b.config.name);
    Some(ScheduleControls {
        paused_pill,
        label,
        tooltip,
        items,
    })
}
