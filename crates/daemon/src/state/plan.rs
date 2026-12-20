use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use deepwork_core::format_time;
use deepwork_core::model::{
    Block, BlockConfig, HARDCORE_LIST, LockKind, WebsiteMode, current_zone, domain_matches_set,
    minute_of_week_in,
};

use crate::webfilter::{AllowlistRule, BlockMeta, WebRules};

use super::breaks::{MIN_BREAK_CHARGE, break_resume_time, effective_break_cooldown_until};
use super::{Daemon, Persisted, Plan, PlanAllowlist};

enum Transition {
    BlockStarted(String),
    UsageLimitReached(String, Option<f64>),
    BlockEnded(String),
    BreakStarted(String, Option<f64>),
    BreakEnded(String),
}

struct PlanSnapshot {
    enforcing_now: HashSet<String>,
    active_now: HashSet<String>,
    on_break_now: HashSet<String>,
    locked_now: HashSet<String>,
    transitions: Vec<Transition>,
    hardcore_wanted: f64,
    block_tunnels: bool,
}

impl Daemon {
    pub(super) fn build_plan(
        &mut self,
        now: f64,
        mow: f64,
        windows: &[Option<(f64, f64)>],
    ) -> Arc<Plan> {
        let snap = self.collect_plan_snapshot(now, windows);
        self.emit_transitions(now, snap.transitions);

        let hardcore_until = self.hardcore_cap(now, snap.hardcore_wanted);
        let frozen_until = self.effective_frozen_until_at(now, mow);
        let frozen = frozen_until > now;
        if !self.was_frozen && frozen && self.p.frozen_until <= now {
            self.push_event(
                now,
                "frozen",
                "Scheduled freeze started".into(),
                "Your computer will stay locked until the scheduled freeze ends.".into(),
            );
        } else if self.was_frozen && !frozen {
            self.push_event(
                now,
                "thawed",
                "Freeze is over".into(),
                "Your computer is unlocked again.".into(),
            );
        }

        let needs_rebuild = self.plan_dirty
            || snap.enforcing_now != self.was_enforcing
            || snap.locked_now != self.was_locked
            || frozen != self.was_frozen
            || self.cached_plan.as_ref().is_none_or(|p| {
                p.hardcore_until != hardcore_until || p.block_tunnels != snap.block_tunnels
            });

        self.was_enforcing = snap.enforcing_now;
        self.was_active = snap.active_now;
        self.was_on_break = snap.on_break_now;
        self.was_locked = snap.locked_now;
        self.was_frozen = frozen;

        if !needs_rebuild && let Some(cached) = &self.cached_plan {
            return Arc::clone(cached);
        }

        let mut plan = Plan {
            block_tunnels: snap.block_tunnels,
            hardcore_until,
            frozen,
            ..Plan::default()
        };
        self.populate_enforcing_targets(&mut plan, now, windows);
        self.populate_metered_targets(&mut plan, now);

        let was_locked = &self.was_locked;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            was_locked.contains(&b.id)
        });

        self.finalize_plan_priorities(&mut plan);
        self.apply_network_flags(&mut plan);

        let plan = Arc::new(plan);
        self.cached_plan = Some(Arc::clone(&plan));
        self.plan_dirty = false;
        self.plan_generation += 1;
        plan
    }

    fn collect_plan_snapshot(&self, now: f64, windows: &[Option<(f64, f64)>]) -> PlanSnapshot {
        let mut snap = PlanSnapshot {
            enforcing_now: HashSet::new(),
            active_now: HashSet::new(),
            on_break_now: HashSet::new(),
            locked_now: HashSet::new(),
            transitions: Vec::new(),
            hardcore_wanted: 0.0,
            block_tunnels: false,
        };
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if let Some(until) = b.hardcore_until_for_window(now, window) {
                snap.hardcore_wanted = snap.hardcore_wanted.max(until);
                snap.block_tunnels = true;
            }
            if b.settings_locked_for_window(now, &self.boot_id, window.is_some()) {
                snap.locked_now.insert(b.id.clone());
            }
            let in_window = window.is_some();
            let on_break = in_window && b.on_break_for_window(now, window);
            let was_active = self.was_active.contains(&b.id);
            let was_on_break = self.was_on_break.contains(&b.id);
            if in_window {
                snap.active_now.insert(b.id.clone());
                if on_break {
                    snap.on_break_now.insert(b.id.clone());
                    if !was_active || !was_on_break {
                        snap.transitions.push(Transition::BreakStarted(
                            b.config.name.clone(),
                            break_resume_time(b, now, window),
                        ));
                    }
                } else {
                    snap.enforcing_now.insert(b.id.clone());
                    if !was_active {
                        if b.usage_exhausted(now)
                            && !b.session_active(now)
                            && b.sched_window(now).is_none()
                        {
                            snap.transitions.push(Transition::UsageLimitReached(
                                b.config.name.clone(),
                                window.map(|(_, end)| end),
                            ));
                        } else {
                            snap.transitions
                                .push(Transition::BlockStarted(b.config.name.clone()));
                        }
                    } else if was_on_break {
                        snap.transitions
                            .push(Transition::BreakEnded(b.config.name.clone()));
                    }
                }
            } else if was_active {
                snap.transitions
                    .push(Transition::BlockEnded(b.config.name.clone()));
            }
        }
        snap
    }

    fn emit_transitions(&mut self, now: f64, transitions: Vec<Transition>) {
        for t in transitions {
            match t {
                Transition::BlockStarted(name) => {
                    self.push_event(
                        now,
                        "block_started",
                        format!("{name} is on"),
                        "Time to focus.".into(),
                    );
                }
                Transition::UsageLimitReached(name, until) => {
                    let body = match until {
                        Some(end) => {
                            let at = format_time(end);
                            if at.is_empty() {
                                "Daily usage limit reached. Blocked until midnight.".into()
                            } else {
                                format!("Daily usage limit reached. Blocked until {at}.")
                            }
                        }
                        None => "Daily usage limit reached. Blocked until tomorrow.".into(),
                    };
                    self.push_event(
                        now,
                        "usage_limit_reached",
                        format!("{name} daily limit reached"),
                        body,
                    );
                }
                Transition::BlockEnded(name) => {
                    self.push_event(
                        now,
                        "block_ended",
                        format!("{name} is off"),
                        "Distractions are unblocked.".into(),
                    );
                }
                Transition::BreakStarted(name, resume) => {
                    let body = match resume {
                        Some(until) => format!("Blocking resumes at {}.", format_time(until)),
                        None => "Blocking is paused for a break.".into(),
                    };
                    self.push_event(now, "break_started", format!("{name} is on a break"), body);
                }
                Transition::BreakEnded(name) => {
                    self.push_event(
                        now,
                        "break_ended",
                        format!("{name} resumed"),
                        "Break is over. Time to focus.".into(),
                    );
                }
            }
        }
    }

    fn populate_enforcing_targets(
        &self,
        plan: &mut Plan,
        now: f64,
        windows: &[Option<(f64, f64)>],
    ) {
        for (b, &window) in self.p.blocks.iter().zip(windows) {
            if !self.was_enforcing.contains(&b.id) {
                continue;
            }
            plan.apps.block.extend(
                b.config
                    .effective_apps()
                    .into_iter()
                    .map(|a| (a, b.config.name.clone())),
            );
            if let Some(allowed) = b.config.allowed_apps() {
                plan.apps
                    .allow_only
                    .push((allowed.to_vec(), b.config.name.clone()));
            }
            plan.window_titles.extend(
                b.config
                    .window_titles
                    .iter()
                    .map(|t| (t.clone(), b.config.name.clone())),
            );
            let meta = BlockMeta {
                block_name: b.config.name.clone(),
                unblock_at: window.map(|(_, end)| end),
                break_available: b.config.allowance_minutes > 0
                    && b.allowance_left(now) >= MIN_BREAK_CHARGE
                    && effective_break_cooldown_until(b, now) == 0.0,
            };
            if let Some(allowed) = b.config.allowed_websites() {
                plan.allow_domains.push(PlanAllowlist {
                    block_id: b.id.clone(),
                    domains: allowed.iter().cloned().collect(),
                    meta: meta.clone(),
                });
            }
            visit_effective_websites(&b.config, |site| {
                if !plan.domains.contains(site) {
                    plan.domains.insert(site.to_string());
                }
                match plan.domain_meta.get_mut(site) {
                    Some(existing) => existing.merge(&meta),
                    None => {
                        plan.domain_meta.insert(site.to_string(), meta.clone());
                    }
                }
            });
        }
    }

    fn populate_metered_targets(&self, plan: &mut Plan, now: f64) {
        for b in &self.p.blocks {
            if !b.usage_limit_active()
                || b.usage_exhausted(now)
                || self.was_enforcing.contains(&b.id)
                || self.was_on_break.contains(&b.id)
            {
                continue;
            }
            if self.caps.apps {
                let effective_apps = b.config.effective_apps();
                if !effective_apps.is_empty() {
                    plan.meter_apps.block.push((b.id.clone(), effective_apps));
                }
                if let Some(allowed) = b.config.allowed_apps() {
                    plan.meter_apps
                        .allow_only
                        .push((b.id.clone(), allowed.to_vec()));
                }
            }
            if self.caps.https_filter {
                let mut blocked = HashSet::new();
                visit_effective_websites(&b.config, |site| {
                    blocked.insert(site.to_string());
                });
                let allowlists = b
                    .config
                    .allowed_websites()
                    .map(|allowed| {
                        vec![AllowlistRule {
                            id: b.id.clone(),
                            domains: allowed.iter().cloned().collect(),
                            meta: BlockMeta {
                                block_name: b.config.name.clone(),
                                unblock_at: None,
                                break_available: false,
                            },
                        }]
                    })
                    .unwrap_or_default();
                let rules = WebRules {
                    blocked,
                    allowlists,
                };
                if rules.is_active() {
                    plan.meter_websites.insert(b.id.clone(), rules);
                }
            }
        }
    }

    fn finalize_plan_priorities(&self, plan: &mut Plan) {
        plan.priority = plan.domains.iter().cloned().collect();
        if !self.p.lock_order.is_empty() {
            // Stable: the rest stays in alphabetical order.
            plan.priority.sort_by_cached_key(|site| {
                self.p.lock_order.get(site).copied().unwrap_or(u64::MAX)
            });
        }
        if !plan.allow_domains.is_empty() {
            let candidates: BTreeSet<String> = plan
                .allow_domains
                .iter()
                .flat_map(|allow| allow.domains.iter().cloned())
                .collect();
            plan.allowed_priority = candidates
                .into_iter()
                .filter(|site| {
                    !domain_matches_set(site, &plan.domains)
                        && plan
                            .allow_domains
                            .iter()
                            .all(|allow| domain_matches_set(site, &allow.domains))
                })
                .collect();
            if !self.p.lock_order.is_empty() {
                plan.allowed_priority.sort_by_cached_key(|site| {
                    self.p.lock_order.get(site).copied().unwrap_or(u64::MAX)
                });
            }
        }
    }

    fn apply_network_flags(&self, plan: &mut Plan) {
        // Hardcore blocks and website allowlists always get the network protections.
        let allowlist_active = !plan.allow_domains.is_empty();
        let websites = !plan.domains.is_empty() || allowlist_active;
        let metering_websites = !plan.meter_websites.is_empty() && self.caps.https_filter;
        plan.block_doh =
            (self.p.settings.block_doh || plan.block_tunnels || allowlist_active) && websites;
        plan.https_filter =
            ((self.p.settings.https_filter || plan.block_tunnels || allowlist_active) && websites)
                || metering_websites;
    }

    /// Numbers the websites of locked blocks in the order they were first
    /// locked, and forgets those no locked block has any more (see
    /// [`Plan::priority`]). A block protected until a date counts while it
    /// isn't running too: websites added to it then must still go behind
    /// the ones it had.
    pub(super) fn order_locked_sites(&mut self, now: f64) {
        let mow = minute_of_week_in(now, &current_zone());
        let compiled_schedules = &self.compiled_schedules;
        let boot_id = &self.boot_id;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            let in_window = compiled_schedules
                .get(&b.id)
                .map_or_else(|| b.window(now), |c| b.window_at(now, c, mow))
                .is_some();
            b.settings_locked_for_window(now, boot_id, in_window)
        });
    }
}

/// Iterate a block's effective denied websites without allocating an
/// intermediate `BTreeSet<String>`.
pub(super) fn visit_effective_websites(cfg: &BlockConfig, mut f: impl FnMut(&str)) {
    let exceptions: Option<HashSet<&str>> = (cfg.website_mode == WebsiteMode::Block
        && !cfg.website_exceptions.is_empty())
    .then(|| cfg.website_exceptions.iter().map(String::as_str).collect());
    let excluded = |w: &str| {
        exceptions
            .as_ref()
            .is_some_and(|ex| domain_matches_set(w, ex))
    };
    if cfg.website_mode == WebsiteMode::Block {
        for w in &cfg.websites {
            if !excluded(w.as_str()) {
                f(w.as_str());
            }
        }
    }
    for l in cfg.effective_lists() {
        if cfg.lock == LockKind::Hardcore && l.id == HARDCORE_LIST {
            for &w in l.websites {
                f(w);
            }
        } else {
            for &w in l.websites {
                if !excluded(w) {
                    f(w);
                }
            }
        }
    }
}

fn order_locked_sites_inner(
    p: &mut Persisted,
    config_dirty: &mut bool,
    mut is_locked: impl FnMut(&Block) -> bool,
) {
    let Persisted {
        blocks,
        lock_order,
        next_lock_order,
        ..
    } = p;
    let mut locked_sites: HashSet<String> = HashSet::new();
    let mut new_locked: Vec<String> = Vec::new();
    for b in blocks.iter() {
        if !is_locked(b) {
            continue;
        }
        new_locked.clear();
        visit_effective_websites(&b.config, |site| {
            if !lock_order.contains_key(site) {
                new_locked.push(site.to_string());
            }
            locked_sites.insert(site.to_string());
        });
        if let Some(allowed) = b.config.allowed_websites() {
            for site in allowed {
                if !lock_order.contains_key(site.as_str()) {
                    new_locked.push(site.clone());
                }
                locked_sites.insert(site.clone());
            }
        }
        if !new_locked.is_empty() {
            new_locked.sort_unstable();
            new_locked.dedup();
            let map = Arc::make_mut(lock_order);
            for site in &new_locked {
                map.insert(site.clone(), *next_lock_order);
                *next_lock_order += 1;
            }
            *config_dirty = true;
        }
    }
    if lock_order
        .keys()
        .any(|site| !locked_sites.contains(site.as_str()))
    {
        let map = Arc::make_mut(lock_order);
        map.retain(|site, _| locked_sites.contains(site.as_str()));
        if map.is_empty() {
            *next_lock_order = 0;
        }
        *config_dirty = true;
    } else if lock_order.is_empty() && *next_lock_order != 0 {
        *next_lock_order = 0;
        *config_dirty = true;
    }
}
