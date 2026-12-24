//! Pure state, allowlist counting, structural diffing, and hero derivation
//! for the Focus ("dashboard") page.

use std::collections::BTreeSet;

use deepwork_core::lists::TargetOs;
use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Capabilities, CooldownPhase, Status};
use deepwork_core::{format_clock, format_time};

use super::super::BlockListTracker;
use crate::pages::settings::{browser_protection_display, extension_status_display};
use crate::util::{
    all_apps_but, all_websites_but, plural, schedule_paused_pill_text, short_duration,
    usage_quota_label,
};
use crate::widgets::ring::{RingColor, RingMode};

/// Case-insensitive substring match against a block's name, websites, apps,
/// and included filter list titles.
pub(crate) fn block_matches_search(config: &BlockConfig, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    if config.name.to_lowercase().contains(&needle) {
        return true;
    }
    if config
        .websites
        .iter()
        .any(|w| w.to_lowercase().contains(&needle))
    {
        return true;
    }
    if config
        .apps
        .iter()
        .any(|a| a.to_lowercase().contains(&needle))
    {
        return true;
    }
    config
        .effective_lists()
        .iter()
        .any(|l| l.name.to_lowercase().contains(&needle))
}

/// Tracks the denominator for the hero break countdown ring without requiring
/// wire-protocol changes. Pomodoro breaks use `BlockConfig::break_length`;
/// manual breaks use the initial observed duration of the active pause window.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct BreakRingTracker {
    observed_until: Option<f64>,
    initial_duration: f64,
}

impl BreakRingTracker {
    pub fn reset(&mut self) {
        self.observed_until = None;
        self.initial_duration = 0.0;
    }

    pub fn progress(&mut self, active: &[&BlockStatus], now: f64) -> (f64, f64) {
        let mut back = f64::MAX;
        let mut known_total: Option<f64> = None;

        for b in active {
            let (b_back, b_total) = if b.paused {
                (b.pause_until, None)
            } else if let Some(detail) = b.pomodoro_detail {
                let total =
                    (detail.break_total_seconds > 0.0).then_some(detail.break_total_seconds);
                (now + detail.seconds_until_switch, total)
            } else {
                let rem = b.pomodoro.map(|p| p.1).unwrap_or(0.0);
                let total = if b.config.break_length > 0 {
                    Some(b.config.break_length as f64 * 60.0)
                } else {
                    None
                };
                (now + rem, total)
            };
            if b_back < back {
                back = b_back;
                known_total = b_total;
            }
        }

        if back == f64::MAX {
            self.reset();
            return (now, 0.0);
        }

        let remaining = (back - now).max(0.0);
        let denom = if let Some(total) = known_total {
            self.observed_until = Some(back);
            self.initial_duration = total.max(remaining);
            self.initial_duration
        } else {
            let same_window = self
                .observed_until
                .is_some_and(|prev| (prev - back).abs() <= 2.0);
            if same_window {
                self.initial_duration = self.initial_duration.max(remaining);
            } else {
                self.observed_until = Some(back);
                self.initial_duration = remaining;
            }
            self.initial_duration
        };
        let frac = if denom > 0.0 {
            (remaining / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (back, frac)
    }
}

pub(crate) fn format_focus_subtitle(what_text: &str, until: &str, ui_suffix: &str) -> String {
    if what_text.is_empty() {
        format!("Focus mode is on until {until}{ui_suffix}")
    } else {
        format!("Blocking {what_text} until {until}{ui_suffix}")
    }
}

pub(crate) fn cooldown_phase(b: &BlockStatus, now: f64) -> u8 {
    match b.cooldown_phase(now) {
        CooldownPhase::Claimable { .. } => 2,
        CooldownPhase::Pending { .. } => 1,
        CooldownPhase::Idle => 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DashboardBlockKey {
    pub id: String,
    pub active: bool,
    pub session_locked: bool,
    pub settings_locked: bool,
    pub commitment_locked: bool,
    pub in_undo_grace: bool,
    pub cooldown_phase: u8,
    pub on_break: bool,
    pub paused: bool,
    pub can_break: bool,
    pub on_cooldown: bool,
    pub protected: bool,
    pub schedule_paused_until_sec: i64,
    pub next_sched_start_sec: Option<i64>,
    pub next_weekly_start_sec: Option<i64>,
    pub upcoming_sessions_sec: Vec<(i64, i64)>,
    pub usage_metering: bool,
    pub usage_exhausted: bool,
    pub usage_label: Option<String>,
}

fn active_deadline_sec(deadline: f64, now: f64) -> i64 {
    if deadline > now {
        deadline.round() as i64
    } else {
        0
    }
}

fn upcoming_sessions_key(b: &BlockStatus) -> Vec<(i64, i64)> {
    b.upcoming_sessions
        .iter()
        .map(|&[s, e]| (s.round() as i64, e.round() as i64))
        .collect()
}

impl DashboardBlockKey {
    pub(crate) fn from_status(b: &BlockStatus, now: f64) -> Self {
        Self {
            id: b.id.clone(),
            active: b.active,
            session_locked: b.session_locked,
            settings_locked: b.settings_locked,
            commitment_locked: b.commitment_locked,
            in_undo_grace: b.undo_grace_until > now,
            cooldown_phase: cooldown_phase(b, now),
            on_break: b.on_break,
            paused: b.paused,
            can_break: b.allowance_left >= 60.0,
            on_cooldown: b.break_cooldown_until > now,
            protected: b.protected,
            schedule_paused_until_sec: active_deadline_sec(b.schedule_paused_until, now),
            next_sched_start_sec: b.next_sched_start.map(|t| t.round() as i64),
            next_weekly_start_sec: b.next_weekly_start.map(|t| t.round() as i64),
            upcoming_sessions_sec: upcoming_sessions_key(b),
            usage_metering: b.usage_metering,
            usage_exhausted: b.usage_exhausted,
            usage_label: usage_quota_label(b),
        }
    }

    pub(crate) fn matches(&self, b: &BlockStatus, now: f64) -> bool {
        self.id == b.id
            && self.active == b.active
            && self.session_locked == b.session_locked
            && self.settings_locked == b.settings_locked
            && self.commitment_locked == b.commitment_locked
            && self.in_undo_grace == (b.undo_grace_until > now)
            && self.cooldown_phase == cooldown_phase(b, now)
            && self.on_break == b.on_break
            && self.paused == b.paused
            && self.can_break == (b.allowance_left >= 60.0)
            && self.on_cooldown == (b.break_cooldown_until > now)
            && self.protected == b.protected
            && self.schedule_paused_until_sec == active_deadline_sec(b.schedule_paused_until, now)
            && self.next_sched_start_sec == b.next_sched_start.map(|t| t.round() as i64)
            && self.next_weekly_start_sec == b.next_weekly_start.map(|t| t.round() as i64)
            && self.upcoming_sessions_sec == upcoming_sessions_key(b)
            && self.usage_metering == b.usage_metering
            && self.usage_exhausted == b.usage_exhausted
            && self.usage_label == usage_quota_label(b)
    }
}

/// Tracks structural changes in the Focus page's block lists so GTK `ListBox`
/// rows are only rebuilt when relevant state or config changes.
#[derive(Default)]
pub(crate) struct DashboardSig {
    tracker: BlockListTracker<DashboardBlockKey>,
}

impl DashboardSig {
    pub(crate) fn changed(&mut self, status: &Status, now: f64) -> bool {
        self.tracker.changed(
            status,
            |k, b| k.matches(b, now),
            |b| DashboardBlockKey::from_status(b, now),
        )
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnforcingCounts {
    pub site_count: usize,
    pub allowed_site_count: Option<usize>,
    pub app_count: usize,
    pub allowed_count: Option<usize>,
}

/// Caches aggregated website/app counts across currently enforcing blocks.
///
/// Cache entries are keyed by `(config_version, enforcing_ids)` and bypassed
/// when `config_version == 0` (legacy daemons without config versioning).
#[derive(Default, Debug)]
pub(crate) struct EnforcingCountsCache {
    valid: bool,
    config_version: u64,
    enforcing_ids: Vec<String>,
    counts: EnforcingCounts,
}

impl EnforcingCountsCache {
    pub(crate) fn get_or_compute(
        &mut self,
        config_version: u64,
        enforcing: &[&BlockStatus],
    ) -> EnforcingCounts {
        let cache_hit = config_version != 0
            && self.valid
            && self.config_version == config_version
            && self.enforcing_ids.len() == enforcing.len()
            && self
                .enforcing_ids
                .iter()
                .zip(enforcing)
                .all(|(id, b)| id == &b.id);
        if cache_hit {
            return self.counts;
        }

        let counts = compute_enforcing_counts(config_version, enforcing);
        self.valid = config_version != 0;
        self.config_version = config_version;
        self.enforcing_ids = enforcing.iter().map(|b| b.id.clone()).collect();
        self.counts = counts;
        counts
    }
}

pub(crate) fn compute_enforcing_counts(
    config_version: u64,
    enforcing: &[&BlockStatus],
) -> EnforcingCounts {
    if enforcing.len() == 1
        && config_version != 0
        && enforcing[0].config.allowed_websites().is_none()
        && enforcing[0].config.allowed_apps().is_none()
    {
        return EnforcingCounts {
            site_count: enforcing[0].effective_website_count,
            allowed_site_count: None,
            app_count: enforcing[0].effective_app_count,
            allowed_count: None,
        };
    }

    let sites: BTreeSet<String> = enforcing
        .iter()
        .flat_map(|b| b.config.effective_websites())
        .collect();
    let allow_site_lists: Vec<BTreeSet<String>> = enforcing
        .iter()
        .filter_map(|b| b.config.allowed_websites())
        .map(|list| list.iter().cloned().collect())
        .collect();
    let allowed_site_count = count_allowed_sites(&sites, &allow_site_lists);

    let apps: BTreeSet<String> = enforcing
        .iter()
        .flat_map(|b| b.config.counted_apps(TargetOs::current()))
        .collect();
    let allow_app_lists: Vec<&[String]> = enforcing
        .iter()
        .filter_map(|b| b.config.allowed_apps())
        .collect();
    let blocked_rules: BTreeSet<String> = enforcing
        .iter()
        .flat_map(|b| b.config.effective_apps())
        .collect();
    let allowed_count = count_allowed_apps(&blocked_rules, &allow_app_lists);

    EnforcingCounts {
        site_count: sites.len(),
        allowed_site_count,
        app_count: apps.len(),
        allowed_count,
    }
}

/// Count candidate allowed websites permitted by every active allowlist and not
/// denied by any active blocklist.
pub(crate) fn count_allowed_sites(
    sites: &BTreeSet<String>,
    allow_site_lists: &[BTreeSet<String>],
) -> Option<usize> {
    (!allow_site_lists.is_empty()).then(|| {
        let candidates: BTreeSet<&str> = allow_site_lists
            .iter()
            .flat_map(|s| s.iter().map(String::as_str))
            .collect();
        candidates
            .into_iter()
            .filter(|site| {
                !deepwork_core::model::domain_matches_set(site, sites)
                    && allow_site_lists
                        .iter()
                        .all(|allow| deepwork_core::model::domain_matches_set(site, allow))
            })
            .count()
    })
}

/// Count apps permitted by every active app allowlist (case-insensitively) and
/// not denied by any active app blocklist.
pub(crate) fn count_allowed_apps(
    apps: &BTreeSet<String>,
    allow_lists: &[&[String]],
) -> Option<usize> {
    let (first, rest) = allow_lists.split_first()?;
    let mut common: BTreeSet<String> = first.iter().map(|a| a.to_lowercase()).collect();
    for list in rest {
        let set: BTreeSet<String> = list.iter().map(|a| a.to_lowercase()).collect();
        common.retain(|a| set.contains(a));
    }
    for blocked in apps {
        common.remove(&blocked.to_lowercase());
    }
    Some(common.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeroClasses {
    pub frozen: bool,
    pub active: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct HeroRing {
    pub fraction: f64,
    pub color: RingColor,
    pub value: String,
    pub caption: &'static str,
    pub mode: RingMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeroAnnouncement {
    Frozen {
        freeze_state: String,
        freeze_message: String,
    },
    Active {
        hero_state: String,
        hero_message: String,
    },
    Idle {
        hero_message: &'static str,
    },
}

#[derive(Clone, PartialEq)]
pub(crate) struct HeroState {
    pub classes: HeroClasses,
    pub title: &'static str,
    pub subtitle: String,
    pub ring: HeroRing,
    pub announcement: HeroAnnouncement,
}

/// Derive the four-state hero presentation (`Frozen`, `Break`, `Focus`, `Idle`)
/// from the current daemon status and active blocks.
pub(crate) fn derive_hero_state(
    status: &Status,
    active: &[&BlockStatus],
    now: f64,
    today_focus_seconds: f64,
    break_tracker: &mut BreakRingTracker,
    counts_cache: &mut EnforcingCountsCache,
) -> HeroState {
    let frozen = status.frozen_until > now;
    let classes = HeroClasses {
        frozen,
        active: !frozen && !active.is_empty(),
    };

    if frozen {
        return derive_frozen_hero(status.frozen_until, now, classes, break_tracker);
    }

    let primary = active.iter().copied().max_by(|a, b| {
        a.window_end
            .unwrap_or(0.0)
            .total_cmp(&b.window_end.unwrap_or(0.0))
    });
    let Some(primary) = primary else {
        return derive_idle_hero(
            status.blocks.is_empty(),
            today_focus_seconds,
            classes,
            break_tracker,
        );
    };

    let enforcing: Vec<&BlockStatus> = active.iter().copied().filter(|b| b.enforcing).collect();
    if enforcing.is_empty() {
        derive_break_hero(active, now, classes, break_tracker)
    } else {
        break_tracker.reset();
        derive_focus_hero(status, active, &enforcing, primary, now, counts_cache)
    }
}

fn derive_frozen_hero(
    frozen_until: f64,
    now: f64,
    classes: HeroClasses,
    break_tracker: &mut BreakRingTracker,
) -> HeroState {
    break_tracker.reset();
    let until = format_time(frozen_until);
    HeroState {
        classes,
        title: "Frozen",
        subtitle: format!("Your computer stays locked until {until}."),
        ring: HeroRing {
            fraction: 1.0,
            color: RingColor::Named("blue".into()),
            value: format_clock(frozen_until - now),
            caption: "FROZEN",
            mode: RingMode::Frozen,
        },
        announcement: HeroAnnouncement::Frozen {
            freeze_state: format!("frozen:{until}"),
            freeze_message: format!("Frozen until {until}. Your computer stays locked."),
        },
    }
}

fn derive_break_hero(
    active: &[&BlockStatus],
    now: f64,
    classes: HeroClasses,
    break_tracker: &mut BreakRingTracker,
) -> HeroState {
    let (back, frac) = break_tracker.progress(active, now);
    let until = format_time(back);
    HeroState {
        classes,
        title: "On a break",
        subtitle: format!("Everything is unblocked until {until}. Enjoy it."),
        ring: HeroRing {
            fraction: frac,
            color: RingColor::Named("green".into()),
            value: format_clock(back - now),
            caption: "BREAK",
            mode: RingMode::Break,
        },
        announcement: HeroAnnouncement::Active {
            hero_state: "break".into(),
            hero_message: format!("On a break. Everything is unblocked until {until}."),
        },
    }
}

fn derive_focus_hero(
    status: &Status,
    active: &[&BlockStatus],
    enforcing: &[&BlockStatus],
    primary: &BlockStatus,
    now: f64,
    counts_cache: &mut EnforcingCountsCache,
) -> HeroState {
    let end = primary.window_end.unwrap_or(now);
    let start = primary.window_start.unwrap_or(now);
    let counts = counts_cache.get_or_compute(status.config_version, enforcing);

    let mut what = Vec::new();
    if let Some(n) = counts.allowed_site_count {
        what.push(all_websites_but(n));
    } else if counts.site_count > 0 {
        what.push(plural(counts.site_count, "website", "websites"));
    }
    if let Some(n) = counts.allowed_count {
        what.push(all_apps_but(n));
    } else if counts.app_count > 0 {
        what.push(plural(counts.app_count, "app", "apps"));
    }

    let locked = active.iter().any(|b| b.session_locked);
    let until = format_time(end);
    let (ui_suffix, spoken_suffix, lock_tag) = if status.hardcore.until > now {
        (" · hardcore", ", hardcore", "hardcore")
    } else if locked {
        (" · locked", ", locked", "locked")
    } else {
        ("", "", "unlocked")
    };

    let what_text = what.join(" and ");
    let frac = ((end - now) / (end - start).max(1.0)).clamp(0.0, 1.0);
    let spoken = if what_text.is_empty() {
        format!("Focus mode is on until {until}{spoken_suffix}.")
    } else {
        format!("Focus mode is on. Blocking {what_text} until {until}{spoken_suffix}.")
    };

    HeroState {
        classes: HeroClasses {
            frozen: false,
            active: true,
        },
        title: "Focus mode is on",
        subtitle: format_focus_subtitle(&what_text, &until, ui_suffix),
        ring: HeroRing {
            fraction: frac,
            color: RingColor::Named(primary.config.color.clone()),
            value: format_clock(end - now),
            caption: "REMAINING",
            mode: RingMode::Focus,
        },
        announcement: HeroAnnouncement::Active {
            hero_state: format!("focus:{what_text}:{until}:{lock_tag}"),
            hero_message: spoken,
        },
    }
}

fn derive_idle_hero(
    blocks_empty: bool,
    today_focus_seconds: f64,
    classes: HeroClasses,
    break_tracker: &mut BreakRingTracker,
) -> HeroState {
    break_tracker.reset();
    let (title, subtitle, hero_message) = if blocks_empty {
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
        classes,
        title,
        subtitle: subtitle.into(),
        ring: HeroRing {
            fraction: 0.0,
            color: RingColor::Accent,
            value: short_duration(today_focus_seconds),
            caption: "FOCUSED TODAY",
            mode: RingMode::Idle,
        },
        announcement: HeroAnnouncement::Idle { hero_message },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuickStartTarget {
    pub block_id: String,
    pub duration_minutes: u32,
    pub label: String,
}

pub(crate) fn format_quick_start_duration(minutes: u32) -> String {
    let days = minutes / (24 * 60);
    let hours = (minutes % (24 * 60)) / 60;
    let mins = minutes % 60;
    match (days, hours, mins) {
        (d, 0, _) if d > 0 => format!("{d}d"),
        (d, h, _) if d > 0 => format!("{d}d {h}h"),
        (0, h, 0) if h > 0 => format!("{h}h"),
        (0, h, m) if h > 0 => format!("{h}h {m}m"),
        _ => format!("{mins}m"),
    }
}

/// Select the hero quick-start block when idle (not frozen and no blocks running).
///
/// Prefers `last_block_id` if that block still exists and is idle, falling back
/// to the first idle block otherwise.
pub(crate) fn select_quick_start_target(
    frozen: bool,
    active: &[&BlockStatus],
    idle: &[&BlockStatus],
    last_block_id: Option<&str>,
    duration_minutes: u32,
) -> Option<QuickStartTarget> {
    if frozen || !active.is_empty() {
        return None;
    }
    let block = last_block_id
        .and_then(|id| idle.iter().copied().find(|b| b.id == id))
        .or_else(|| idle.first().copied())?;
    let dur = format_quick_start_duration(duration_minutes);
    Some(QuickStartTarget {
        block_id: block.id.clone(),
        duration_minutes,
        label: format!("Start {} · {dur}", block.config.name),
    })
}

/// Pure display state for the first-run protection readiness card on the Focus page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadinessCardState {
    pub visible: bool,
    pub browser_icon: &'static str,
    pub browser_summary: String,
    pub browser_warnings: Vec<(String, String)>,
    pub extension_icon: &'static str,
    pub extension_summary: String,
    pub show_https_filter_hint: bool,
}

/// Derive the Focus page protection readiness card state from dismissal preference,
/// live daemon status, and platform capabilities.
pub(crate) fn derive_readiness_card_state(
    dismissed: bool,
    status: &Status,
    caps: &Capabilities,
) -> ReadinessCardState {
    let bp = browser_protection_display(&status.browser_policies, caps);
    let ext = extension_status_display(&status.extension);
    let has_blocks = !status.blocks.is_empty();
    let has_active_session = status.blocks.iter().any(|b| b.active);
    ReadinessCardState {
        visible: !dismissed && !has_blocks && !has_active_session,
        browser_icon: bp.icon,
        browser_summary: bp.summary,
        browser_warnings: bp.warnings,
        extension_icon: ext.icon,
        extension_summary: ext.subtitle,
        show_https_filter_hint: caps.https_filter && !status.settings.https_filter,
    }
}

/// Actions exposed by the Focus row schedule menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleMenuAction {
    SkipNext,
    PauseSchedule,
    ChangePause,
    ResumeSchedule,
}

impl ScheduleMenuAction {
    pub(crate) const fn action_name(self) -> &'static str {
        match self {
            Self::SkipNext => "skip-next",
            Self::PauseSchedule => "pause-schedule",
            Self::ChangePause => "change-pause",
            Self::ResumeSchedule => "resume-schedule",
        }
    }
}

/// A single labeled item in the Focus row schedule popover menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleMenuItem {
    pub action: ScheduleMenuAction,
    pub label: &'static str,
}

/// Pure display state for the Focus row schedule status pill and menu button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleControlsState {
    pub paused_pill: Option<String>,
    pub button_label: &'static str,
    pub accessible_label: String,
    pub tooltip: &'static str,
    pub items: [ScheduleMenuItem; 2],
}

/// Derive the Focus row schedule controls for an idle or active block.
///
/// Returns `None` when the block does not have an enabled non-empty schedule.
pub(crate) fn derive_schedule_controls(b: &BlockStatus, now: f64) -> Option<ScheduleControlsState> {
    if !b.config.schedule_enabled || b.config.schedule.is_empty() {
        return None;
    }

    let paused_pill = schedule_paused_pill_text(b, now);
    let accessible_label = format!("Schedule for {}", b.config.name);

    if paused_pill.is_some() {
        Some(ScheduleControlsState {
            paused_pill,
            button_label: "Schedule",
            accessible_label,
            tooltip: "Schedule paused — change or resume",
            items: [
                ScheduleMenuItem {
                    action: ScheduleMenuAction::ChangePause,
                    label: "Change…",
                },
                ScheduleMenuItem {
                    action: ScheduleMenuAction::ResumeSchedule,
                    label: "Resume schedule",
                },
            ],
        })
    } else {
        let tooltip = if b.commitment_locked {
            if b.config.lock.is_strict() {
                "Committed — starts soon and can't be paused or skipped"
            } else {
                "Committed — unlock required to pause or skip"
            }
        } else {
            "Schedule actions"
        };
        Some(ScheduleControlsState {
            paused_pill: None,
            button_label: "Schedule",
            accessible_label,
            tooltip,
            items: [
                ScheduleMenuItem {
                    action: ScheduleMenuAction::SkipNext,
                    label: "Skip next",
                },
                ScheduleMenuItem {
                    action: ScheduleMenuAction::PauseSchedule,
                    label: "Pause schedule",
                },
            ],
        })
    }
}
