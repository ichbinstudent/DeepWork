use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use deepwork_core::format_time;
use deepwork_core::model::{
    Block, BlockConfig, HARDCORE_LIST, LockKind, Settings, TimeZone, WebsiteMode, current_zone,
    domain_matches_set, is_bare_domain_rule, is_path_or_wildcard_rule, minute_of_week_in,
    website_rule_covered_by, website_rule_host,
};
use deepwork_core::protocol::{FREEZE_SESSION_BLOCK_ID, SessionTrigger};

use crate::webfilter::{AllowlistRule, BlockMeta, WebRules};

use super::breaks::{MIN_BREAK_CHARGE, break_resume_time, effective_break_cooldown_until};
use super::{Daemon, Persisted, Plan, PlanAllowlist};

enum Transition {
    BlockStarted {
        id: String,
        name: String,
        trigger: SessionTrigger,
    },
    UsageLimitReached {
        id: String,
        name: String,
        until: Option<f64>,
    },
    BlockEnded {
        id: String,
        name: String,
    },
    BreakStarted {
        id: String,
        name: String,
        resume: Option<f64>,
    },
    BreakEnded {
        id: String,
        name: String,
    },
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

struct EnforcingWebsiteRules {
    all_denied: BTreeSet<String>,
    user_defined_rules: HashSet<String>,
    raw_allow_sets: Vec<BTreeSet<String>>,
    active_path_exceptions: Vec<String>,
}

struct CollectedEnforcingTargets<'a> {
    all_denied: BTreeSet<String>,
    user_defined_rules: HashSet<String>,
    raw_allow_sets: Vec<BTreeSet<String>>,
    hardcore_domains: HashSet<&'static str>,
    candidate_path_exceptions: BTreeSet<String>,
    block_indices: Vec<BlockRuleIndex<'a>>,
}

/// Per-block index of effective denied rules and website exceptions built in a
/// single pass so path exception resolution avoids nested full scans.
struct BlockRuleIndex<'a> {
    denied_bare: HashSet<&'a str>,
    denied_paths_by_host: HashMap<&'a str, Vec<&'a str>>,
    exception_bare: HashSet<&'a str>,
    exception_paths_exact: HashSet<&'a str>,
    exception_paths_by_host: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> BlockRuleIndex<'a> {
    fn from_exceptions(cfg: &'a BlockConfig) -> Self {
        let mut exception_bare = HashSet::new();
        let mut exception_paths_exact = HashSet::new();
        let mut exception_paths_by_host: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        for ex in &cfg.website_exceptions {
            let ex = ex.as_str();
            if is_bare_domain_rule(ex) {
                exception_bare.insert(ex);
            } else {
                exception_paths_exact.insert(ex);
                exception_paths_by_host
                    .entry(website_rule_host(ex))
                    .or_default()
                    .push(ex);
            }
        }
        Self {
            denied_bare: HashSet::new(),
            denied_paths_by_host: HashMap::new(),
            exception_bare,
            exception_paths_exact,
            exception_paths_by_host,
        }
    }

    #[inline]
    fn insert_denied(&mut self, site: &'a str) {
        if is_bare_domain_rule(site) {
            self.denied_bare.insert(site);
        } else {
            self.denied_paths_by_host
                .entry(website_rule_host(site))
                .or_default()
                .push(site);
        }
    }

    fn denies_rule(&self, target_rule: &str, target_host: &str) -> bool {
        if domain_matches_set(target_host, &self.denied_bare) {
            return true;
        }
        if self.denied_paths_by_host.is_empty() {
            return false;
        }
        let mut suffix = target_host;
        loop {
            if let Some(rules) = self.denied_paths_by_host.get(suffix)
                && rules
                    .iter()
                    .any(|rule| website_rule_covered_by(target_rule, rule))
            {
                return true;
            }
            match suffix.find('.') {
                Some(i) => suffix = &suffix[i + 1..],
                None => return false,
            }
        }
    }

    fn excepts_rule(&self, target_rule: &str, target_host: &str) -> bool {
        if !self.exception_bare.is_empty() && domain_matches_set(target_host, &self.exception_bare)
        {
            return true;
        }
        if self.exception_paths_exact.contains(target_rule) {
            return true;
        }
        if self.exception_paths_by_host.is_empty() {
            return false;
        }
        let mut suffix = target_host;
        loop {
            if let Some(rules) = self.exception_paths_by_host.get(suffix)
                && rules
                    .iter()
                    .any(|b_ex| website_rule_covered_by(target_rule, b_ex))
            {
                return true;
            }
            match suffix.find('.') {
                Some(i) => suffix = &suffix[i + 1..],
                None => return false,
            }
        }
    }
}

impl Daemon {
    pub(super) fn build_plan(
        &mut self,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        windows: &[Option<(f64, f64)>],
    ) -> Arc<Plan> {
        let snap = self.collect_plan_snapshot(now, mow, zone, windows);
        self.emit_transitions(now, snap.transitions);

        let hardcore_until = self.hardcore_cap(now, snap.hardcore_wanted);
        let frozen_until = self.effective_frozen_until_at(now, mow);
        let frozen = frozen_until > now;
        if !self.was_frozen && frozen {
            self.open_session(
                FREEZE_SESSION_BLOCK_ID.into(),
                "Freeze".into(),
                SessionTrigger::Freeze,
                now,
            );
            if self.p.frozen_until <= now {
                self.push_event(
                    now,
                    "frozen",
                    "Scheduled freeze started".into(),
                    "Your computer will stay locked until the scheduled freeze ends.".into(),
                );
            }
        } else if self.was_frozen && !frozen {
            self.close_session(FREEZE_SESSION_BLOCK_ID, now);
            self.push_event(
                now,
                "thawed",
                "Freeze is over".into(),
                "Your computer is unlocked again.".into(),
            );
        }

        let foreground_app_metering = self.p.settings.foreground_app_metering;
        let (defer_chromium_url_filter, defer_firefox_url_filter) = self.extension_defer_flags(now);
        let needs_rebuild = self.plan_dirty
            || snap.enforcing_now != self.was_enforcing
            || snap.locked_now != self.was_locked
            || frozen != self.was_frozen
            || self.cached_plan.as_ref().is_none_or(|p| {
                p.hardcore_until != hardcore_until
                    || p.block_tunnels != snap.block_tunnels
                    || p.foreground_app_metering != foreground_app_metering
                    || p.defer_chromium_url_filter != defer_chromium_url_filter
                    || p.defer_firefox_url_filter != defer_firefox_url_filter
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
            foreground_app_metering,
            defer_chromium_url_filter,
            defer_firefox_url_filter,
            ..Plan::default()
        };
        let rules = self.populate_enforcing_targets(&mut plan, now, windows);
        self.populate_metered_targets(&mut plan, now);

        let was_locked = &self.was_locked;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            was_locked.contains(&b.id)
        });

        self.finalize_plan_priorities(&mut plan, rules);
        self.apply_network_flags(&mut plan);

        let plan = Arc::new(plan);
        self.cached_plan = Some(Arc::clone(&plan));
        self.plan_dirty = false;
        self.plan_generation += 1;
        plan
    }

    fn collect_plan_snapshot(
        &self,
        now: f64,
        mow: f64,
        zone: &TimeZone,
        windows: &[Option<(f64, f64)>],
    ) -> PlanSnapshot {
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
            let in_undo_grace = self.block_in_undo_grace_at(b, now, mow, zone);
            if let Some(until) = b.hardcore_until_for_window(now, window, in_undo_grace) {
                snap.hardcore_wanted = snap.hardcore_wanted.max(until);
                snap.block_tunnels = true;
            }
            if b.settings_locked_for_window(now, &self.boot_id, window.is_some(), in_undo_grace) {
                snap.locked_now.insert(b.id.clone());
            }
            let in_window = window.is_some();
            let non_manual_active = self.block_non_manual_window_active_at(b, now, mow, zone);
            let on_break =
                in_window && b.on_break_for_window_scoped(now, window, non_manual_active);
            let was_active = self.was_active.contains(&b.id);
            let was_on_break = self.was_on_break.contains(&b.id);
            if in_window {
                snap.active_now.insert(b.id.clone());
                if on_break {
                    snap.on_break_now.insert(b.id.clone());
                    if !was_active || !was_on_break {
                        snap.transitions.push(Transition::BreakStarted {
                            id: b.id.clone(),
                            name: b.config.name.clone(),
                            resume: break_resume_time(b, now, window, non_manual_active),
                        });
                    }
                } else {
                    snap.enforcing_now.insert(b.id.clone());
                    if !was_active {
                        if b.usage_exhausted(now)
                            && !b.session_active(now)
                            && b.sched_window(now).is_none()
                        {
                            snap.transitions.push(Transition::UsageLimitReached {
                                id: b.id.clone(),
                                name: b.config.name.clone(),
                                until: window.map(|(_, end)| end),
                            });
                        } else {
                            let trigger = if b.session_active(now) {
                                SessionTrigger::Manual
                            } else {
                                SessionTrigger::Scheduled
                            };
                            snap.transitions.push(Transition::BlockStarted {
                                id: b.id.clone(),
                                name: b.config.name.clone(),
                                trigger,
                            });
                        }
                    } else if was_on_break {
                        snap.transitions.push(Transition::BreakEnded {
                            id: b.id.clone(),
                            name: b.config.name.clone(),
                        });
                    }
                }
            } else if was_active {
                snap.transitions.push(Transition::BlockEnded {
                    id: b.id.clone(),
                    name: b.config.name.clone(),
                });
            }
        }
        snap
    }

    fn emit_transitions(&mut self, now: f64, transitions: Vec<Transition>) {
        for t in transitions {
            match t {
                Transition::BlockStarted { id, name, trigger } => {
                    self.open_session(id.clone(), name.clone(), trigger, now);
                    self.push_block_event(
                        now,
                        "block_started",
                        format!("{name} is on"),
                        "Time to focus.".into(),
                        Some(id),
                        Some(name),
                    );
                }
                Transition::UsageLimitReached { id, name, until } => {
                    self.open_session(id.clone(), name.clone(), SessionTrigger::UsageLimit, now);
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
                    self.push_block_event(
                        now,
                        "usage_limit_reached",
                        format!("{name} daily limit reached"),
                        body,
                        Some(id),
                        Some(name),
                    );
                }
                Transition::BlockEnded { id, name } => {
                    self.close_session(&id, now);
                    self.push_block_event(
                        now,
                        "block_ended",
                        format!("{name} is off"),
                        "Distractions are unblocked.".into(),
                        Some(id),
                        Some(name),
                    );
                }
                Transition::BreakStarted { id, name, resume } => {
                    let body = match resume {
                        Some(until) => format!("Blocking resumes at {}.", format_time(until)),
                        None => "Blocking is paused for a break.".into(),
                    };
                    self.push_block_event(
                        now,
                        "break_started",
                        format!("{name} is on a break"),
                        body,
                        Some(id),
                        Some(name),
                    );
                }
                Transition::BreakEnded { id, name } => {
                    self.push_block_event(
                        now,
                        "break_ended",
                        format!("{name} resumed"),
                        "Break is over. Time to focus.".into(),
                        Some(id),
                        Some(name),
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
    ) -> EnforcingWebsiteRules {
        let CollectedEnforcingTargets {
            all_denied,
            mut user_defined_rules,
            raw_allow_sets,
            hardcore_domains,
            candidate_path_exceptions,
            block_indices,
        } = self.collect_enforcing_block_targets(plan, now, windows);

        let active_path_exceptions = resolve_active_path_exceptions_indexed(
            candidate_path_exceptions,
            &hardcore_domains,
            &block_indices,
        );

        demote_excepted_domains_to_browser(plan, &active_path_exceptions, &mut user_defined_rules);

        EnforcingWebsiteRules {
            all_denied,
            user_defined_rules,
            raw_allow_sets,
            active_path_exceptions,
        }
    }

    fn collect_enforcing_block_targets<'a>(
        &'a self,
        plan: &mut Plan,
        now: f64,
        windows: &[Option<(f64, f64)>],
    ) -> CollectedEnforcingTargets<'a> {
        let mut all_denied: BTreeSet<String> = BTreeSet::new();
        let mut user_defined_rules: HashSet<String> = HashSet::new();
        let mut raw_allow_sets: Vec<BTreeSet<String>> = Vec::new();
        let mut hardcore_domains: HashSet<&'static str> = HashSet::new();
        let mut candidate_path_exceptions: BTreeSet<String> = BTreeSet::new();
        let has_any_path_exceptions = self.p.blocks.iter().any(|b| {
            self.was_enforcing.contains(&b.id)
                && b.config.website_mode == WebsiteMode::Block
                && b.config
                    .website_exceptions
                    .iter()
                    .any(|ex| is_path_or_wildcard_rule(ex))
        });
        let mut block_indices: Vec<BlockRuleIndex<'a>> = Vec::new();
        for ((block_idx, b), &window) in self.p.blocks.iter().enumerate().zip(windows) {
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
            if b.config.lock == LockKind::Hardcore
                && let Some(hc) = deepwork_core::lists::get(HARDCORE_LIST)
            {
                hardcore_domains.extend(hc.websites.iter().copied());
            }
            let mut block_index =
                if has_any_path_exceptions && b.config.website_mode == WebsiteMode::Block {
                    for ex in &b.config.website_exceptions {
                        if is_path_or_wildcard_rule(ex) {
                            candidate_path_exceptions.insert(ex.clone());
                        }
                    }
                    Some(BlockRuleIndex::from_exceptions(&b.config))
                } else {
                    None
                };
            plan.window_titles.extend(
                b.config
                    .window_titles
                    .iter()
                    .map(|t| (t.clone(), b.config.name.clone())),
            );
            let message = resolve_block_message(&b.config, &self.p.settings, block_idx);
            let redirect_url = resolve_redirect_url(&b.config, &self.p.settings);
            let meta = BlockMeta {
                block_id: b.id.clone(),
                block_name: b.config.name.clone(),
                unblock_at: window.map(|(_, end)| end),
                break_available: b.config.allowance_minutes > 0
                    && b.allowance_left(now) >= MIN_BREAK_CHARGE
                    && effective_break_cooldown_until(b, now) == 0.0,
                message,
                redirect_url,
            };
            if let Some(allowed) = b.config.allowed_websites() {
                // Network-layer allowlists only match hostnames; browser policies
                // receive the exact URL rules via `allowed_priority`.
                plan.allow_domains.push(PlanAllowlist {
                    block_id: b.id.clone(),
                    domains: allowed
                        .iter()
                        .map(|site| website_rule_host(site).to_string())
                        .collect(),
                    rules: allowed.iter().cloned().collect(),
                    meta: meta.clone(),
                });
                raw_allow_sets.push(allowed.iter().cloned().collect());
            }
            visit_effective_websites_tagged(
                &b.config,
                &self.p.custom_lists,
                |site, is_user_defined| {
                    if let Some(idx) = block_index.as_mut() {
                        idx.insert_denied(site);
                    }
                    if !all_denied.contains(site) {
                        all_denied.insert(site.to_string());
                    }
                    if is_user_defined && !user_defined_rules.contains(site) {
                        user_defined_rules.insert(site.to_string());
                    }
                    if is_bare_domain_rule(site) {
                        if !plan.domains.contains(site) {
                            plan.domains.insert(site.to_string());
                        }
                        match plan.domain_meta.get_mut(site) {
                            Some(existing) => existing.merge(&meta),
                            None => {
                                plan.domain_meta.insert(site.to_string(), meta.clone());
                            }
                        }
                    } else {
                        match plan.browser_rule_meta.get_mut(site) {
                            Some(existing) => existing.merge(&meta),
                            None => {
                                plan.browser_rule_meta
                                    .insert(site.to_string(), meta.clone());
                            }
                        }
                    }
                },
            );
            if let Some(idx) = block_index {
                block_indices.push(idx);
            }
        }
        CollectedEnforcingTargets {
            all_denied,
            user_defined_rules,
            raw_allow_sets,
            hardcore_domains,
            candidate_path_exceptions,
            block_indices,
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
                visit_effective_websites_with(&b.config, &self.p.custom_lists, |site| {
                    if is_bare_domain_rule(site) {
                        blocked.insert(site.to_string());
                    }
                });
                let allowlists = b
                    .config
                    .allowed_websites()
                    .map(|allowed| {
                        vec![AllowlistRule {
                            id: b.id.clone(),
                            domains: allowed
                                .iter()
                                .map(|site| website_rule_host(site).to_string())
                                .collect(),
                            meta: BlockMeta {
                                block_id: b.id.clone(),
                                block_name: b.config.name.clone(),
                                unblock_at: None,
                                break_available: false,
                                message: None,
                                redirect_url: None,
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

    fn finalize_plan_priorities(&self, plan: &mut Plan, rules: EnforcingWebsiteRules) {
        let EnforcingWebsiteRules {
            all_denied,
            user_defined_rules,
            raw_allow_sets,
            active_path_exceptions,
        } = rules;
        plan.priority = plan.domains.iter().cloned().collect();
        if !self.p.lock_order.is_empty() {
            // Stable: the rest stays in alphabetical order.
            plan.priority.sort_by_cached_key(|site| {
                self.p.lock_order.get(site).copied().unwrap_or(u64::MAX)
            });
        }

        // Browser policies receive all denied rules (bare domains, path/wildcard
        // rules, and bare domains with active path exceptions). Prioritize
        // user-defined rules (and browser-only rules) ahead of bulk filter lists
        // within the 1000-entry browser cap, preserving lock order within each tier.
        plan.browser_priority = all_denied.iter().cloned().collect();
        plan.browser_priority.sort_by_cached_key(|site| {
            let is_bulk_only =
                is_bare_domain_rule(site) && !user_defined_rules.contains(site.as_str());
            let lock_ord = self.p.lock_order.get(site).copied().unwrap_or(u64::MAX);
            (is_bulk_only, lock_ord)
        });
        plan.browser_exceptions = active_path_exceptions;

        if !raw_allow_sets.is_empty() {
            let candidates: BTreeSet<String> = raw_allow_sets
                .iter()
                .flat_map(|allow| allow.iter().cloned())
                .collect();
            let denied_bare: HashSet<&str> = all_denied
                .iter()
                .filter(|s| is_bare_domain_rule(s))
                .map(String::as_str)
                .collect();
            let denied_paths: Vec<&str> = all_denied
                .iter()
                .filter(|s| is_path_or_wildcard_rule(s))
                .map(String::as_str)
                .collect();
            plan.allowed_priority = candidates
                .into_iter()
                .filter(|site| {
                    let denied = domain_matches_set(website_rule_host(site), &denied_bare)
                        || (is_path_or_wildcard_rule(site)
                            && denied_paths
                                .iter()
                                .any(|d| website_rule_covered_by(site, d)));
                    !denied
                        && raw_allow_sets.iter().all(|allow| {
                            allow
                                .iter()
                                .any(|allowed_rule| website_rule_covered_by(site, allowed_rule))
                        })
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
        plan.block_doh = (self.p.settings.block_doh || plan.block_tunnels || allowlist_active)
            && (websites || metering_websites);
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
        let zone = self.zone.clone().unwrap_or_else(current_zone);
        let mow = minute_of_week_in(now, &zone);
        let compiled_schedules = &self.compiled_schedules;
        let boot_id = &self.boot_id;
        order_locked_sites_inner(&mut self.p, &mut self.config_dirty, |b| {
            let in_window = compiled_schedules
                .get(&b.id)
                .map_or_else(|| b.window(now), |c| b.window_at(now, c, mow))
                .is_some();
            let in_undo_grace = compiled_schedules.get(&b.id).map_or_else(
                || b.in_undo_grace_in(now, &zone),
                |c| b.in_undo_grace_at(now, c, mow, &zone),
            );
            b.settings_locked_for_window(now, boot_id, in_window, in_undo_grace)
        });
    }
}

/// Resolve active path/wildcard exceptions across enforcing blocks using
/// pre-built per-block rule indices:
/// 1. Hardcore blocks' `HARDCORE_LIST` domains are immune to path exceptions.
/// 2. An exception only takes effect if some active block denies it and no
///    active block denies it unconditionally (without an exception covering it).
fn resolve_active_path_exceptions_indexed(
    candidate_path_exceptions: BTreeSet<String>,
    hardcore_domains: &HashSet<&'static str>,
    block_indices: &[BlockRuleIndex<'_>],
) -> Vec<String> {
    if candidate_path_exceptions.is_empty() {
        return Vec::new();
    }
    let mut active_path_exceptions: Vec<String> = Vec::new();
    for ex in candidate_path_exceptions {
        let ex_host = website_rule_host(&ex);
        if !hardcore_domains.is_empty() && domain_matches_set(ex_host, hardcore_domains) {
            continue;
        }
        let mut denied_by_any = false;
        let mut unconditionally_denied = false;
        for idx in block_indices {
            if !idx.denies_rule(&ex, ex_host) {
                continue;
            }
            denied_by_any = true;
            if !idx.excepts_rule(&ex, ex_host) {
                unconditionally_denied = true;
                break;
            }
        }
        if denied_by_any && !unconditionally_denied {
            active_path_exceptions.push(ex);
        }
    }
    active_path_exceptions
}

/// Resolve active path/wildcard exceptions directly from block configs (used by
/// unit tests to exercise the indexed resolver in isolation).
#[cfg(test)]
pub(super) fn resolve_active_path_exceptions(
    candidate_path_exceptions: BTreeSet<String>,
    hardcore_domains: &HashSet<&'static str>,
    active_block_configs: &[&BlockConfig],
    custom_lists: &[deepwork_core::model::CustomList],
) -> Vec<String> {
    if candidate_path_exceptions.is_empty() {
        return Vec::new();
    }
    let block_indices: Vec<BlockRuleIndex<'_>> = active_block_configs
        .iter()
        .copied()
        .filter(|cfg| cfg.website_mode == WebsiteMode::Block)
        .map(|cfg| {
            let mut idx = BlockRuleIndex::from_exceptions(cfg);
            visit_effective_websites_with(cfg, custom_lists, |site| {
                idx.insert_denied(site);
            });
            idx
        })
        .collect();
    resolve_active_path_exceptions_indexed(
        candidate_path_exceptions,
        hardcore_domains,
        &block_indices,
    )
}

/// Demote bare domains with active path exceptions from network-layer blocking
/// (`/etc/hosts` and the Linux SNI proxy) to browser-policy enforcement,
/// removing their network metadata and promoting them into `user_defined_rules`
/// so they are not evicted behind bulk filter lists.
pub(super) fn demote_excepted_domains_to_browser(
    plan: &mut Plan,
    active_path_exceptions: &[String],
    user_defined_rules: &mut HashSet<String>,
) {
    if active_path_exceptions.is_empty() {
        return;
    }
    let excepted_hosts: HashSet<&str> = active_path_exceptions
        .iter()
        .map(|ex| website_rule_host(ex))
        .collect();
    for host in excepted_hosts {
        let mut suffix = host;
        loop {
            if let Some(domain) = plan.domains.take(suffix) {
                if let Some(meta) = plan.domain_meta.remove(&domain) {
                    match plan.browser_rule_meta.get_mut(&domain) {
                        Some(existing) => existing.merge(&meta),
                        None => {
                            plan.browser_rule_meta.insert(domain.clone(), meta);
                        }
                    }
                }
                // Promote domains with active path exceptions into the user-defined
                // browser tier so they aren't evicted behind bulk filter lists.
                user_defined_rules.insert(domain);
            }
            match suffix.find('.') {
                Some(i) => suffix = &suffix[i + 1..],
                None => break,
            }
        }
    }
}

/// Iterate a block's effective denied websites without allocating an
/// intermediate `BTreeSet<String>`.
#[cfg(test)]
pub(super) fn visit_effective_websites(cfg: &BlockConfig, f: impl FnMut(&str)) {
    visit_effective_websites_with(cfg, &[], f);
}

/// Iterate a block's effective denied websites, resolving custom lists.
pub(super) fn visit_effective_websites_with<'a>(
    cfg: &'a BlockConfig,
    custom_lists: &'a [deepwork_core::model::CustomList],
    mut f: impl FnMut(&'a str),
) {
    visit_effective_websites_tagged(cfg, custom_lists, |site, _| f(site));
}

/// Iterate a block's effective denied websites, tagging whether each entry came
/// from the block's own user-defined `websites` list (`true`) vs a filter list
/// (`false`).
fn visit_effective_websites_tagged<'a>(
    cfg: &'a BlockConfig,
    custom_lists: &'a [deepwork_core::model::CustomList],
    mut f: impl FnMut(&'a str, bool),
) {
    let bare_exceptions: Option<HashSet<&str>> =
        (cfg.website_mode == WebsiteMode::Block && !cfg.website_exceptions.is_empty()).then(|| {
            cfg.website_exceptions
                .iter()
                .filter(|w| is_bare_domain_rule(w))
                .map(String::as_str)
                .collect()
        });
    let path_exceptions: Vec<&str> = if cfg.website_mode == WebsiteMode::Block {
        cfg.website_exceptions
            .iter()
            .filter(|w| is_path_or_wildcard_rule(w))
            .map(String::as_str)
            .collect()
    } else {
        Vec::new()
    };
    let excluded = |w: &str| {
        if bare_exceptions
            .as_ref()
            .is_some_and(|ex| domain_matches_set(website_rule_host(w), ex))
        {
            return true;
        }
        is_path_or_wildcard_rule(w)
            && path_exceptions
                .iter()
                .any(|ex| website_rule_covered_by(w, ex))
    };
    if cfg.website_mode == WebsiteMode::Block {
        for w in &cfg.websites {
            if !excluded(w.as_str()) {
                f(w.as_str(), true);
            }
        }
    }
    for l in cfg.effective_lists() {
        if cfg.lock == LockKind::Hardcore && l.id == HARDCORE_LIST {
            for &w in l.websites {
                f(w, false);
            }
        } else {
            for &w in l.websites {
                if !excluded(w) {
                    f(w, false);
                }
            }
        }
    }
    if !custom_lists.is_empty() {
        for id in &cfg.lists {
            if let Some(cl) = custom_lists.iter().find(|c| c.id == *id) {
                for w in &cl.websites {
                    if !excluded(w.as_str()) {
                        f(w.as_str(), false);
                    }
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
        custom_lists,
        lock_order,
        next_lock_order,
        ..
    } = p;
    let mut locked_sites: HashSet<String> = HashSet::new();
    let mut new_locked_user: Vec<String> = Vec::new();
    let mut new_locked_list: Vec<String> = Vec::new();
    for b in blocks.iter() {
        if !is_locked(b) {
            continue;
        }
        new_locked_user.clear();
        new_locked_list.clear();
        visit_effective_websites_tagged(&b.config, custom_lists, |site, is_user| {
            if !lock_order.contains_key(site) {
                if is_user || is_path_or_wildcard_rule(site) {
                    new_locked_user.push(site.to_string());
                } else {
                    new_locked_list.push(site.to_string());
                }
            }
            locked_sites.insert(site.to_string());
        });
        if let Some(allowed) = b.config.allowed_websites() {
            for site in allowed {
                if !lock_order.contains_key(site.as_str()) {
                    new_locked_user.push(site.clone());
                }
                locked_sites.insert(site.clone());
            }
        }
        if !new_locked_user.is_empty() || !new_locked_list.is_empty() {
            new_locked_user.sort_unstable();
            new_locked_user.dedup();
            new_locked_list.sort_unstable();
            new_locked_list.dedup();
            let map = Arc::make_mut(lock_order);
            for site in new_locked_user.iter().chain(new_locked_list.iter()) {
                if !map.contains_key(site.as_str()) {
                    map.insert(site.clone(), *next_lock_order);
                    *next_lock_order += 1;
                }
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

fn resolve_block_message(
    cfg: &BlockConfig,
    settings: &Settings,
    block_idx: usize,
) -> Option<String> {
    if !cfg.block_message.trim().is_empty() {
        return Some(cfg.block_message.trim().to_string());
    }
    if !settings.block_message.trim().is_empty() {
        return Some(settings.block_message.trim().to_string());
    }
    if !settings.block_quotes.is_empty() {
        let quote = &settings.block_quotes[block_idx % settings.block_quotes.len()];
        let trimmed = quote.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn resolve_redirect_url(cfg: &BlockConfig, settings: &Settings) -> Option<String> {
    if !cfg.redirect_url.trim().is_empty() {
        return Some(cfg.redirect_url.trim().to_string());
    }
    if !settings.redirect_url.trim().is_empty() {
        return Some(settings.redirect_url.trim().to_string());
    }
    None
}
