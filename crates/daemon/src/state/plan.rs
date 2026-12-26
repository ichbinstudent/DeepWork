use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use deepwork_core::model::{
    Block, BlockConfig, CustomList, HARDCORE_LIST, LockKind, WebsiteMode, domain_matches_set,
    domain_suffixes, is_bare_domain_rule, is_path_or_wildcard_rule, website_rule_covered_by,
    website_rule_host,
};
use deepwork_core::protocol::{ExtensionAllowlist, FREEZE_SESSION_BLOCK_ID, SessionTrigger};
use deepwork_core::{format_time, lists};

use crate::webfilter::{AllowlistRule, BlockMeta, WebRules};

use super::breaks::{MIN_BREAK_CHARGE, break_resume_time, effective_break_cooldown_until};
use super::{Daemon, Persisted, Plan};

/// Website rules, to look up whether they cover another one.
#[derive(Default)]
struct RuleSet<'a> {
    domains: HashSet<&'a str>,
    /// The ones with a path, by their host.
    paths: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> RuleSet<'a> {
    fn new(rules: impl IntoIterator<Item = &'a str>) -> Self {
        let mut set = Self::default();
        for rule in rules {
            if is_bare_domain_rule(rule) {
                set.domains.insert(rule);
            } else {
                set.paths
                    .entry(website_rule_host(rule))
                    .or_default()
                    .push(rule);
            }
        }
        set
    }

    fn covers(&self, rule: &str) -> bool {
        let host = website_rule_host(rule);
        let mut paths = domain_suffixes(host).filter_map(|domain| self.paths.get(domain));
        domain_matches_set(host, &self.domains)
            || paths.any(|paths| paths.iter().any(|path| website_rule_covered_by(rule, path)))
    }
}

/// The exceptions with a path that browsers have to make for blocks that are
/// on. One only takes effect if some block denies it and none does so without
/// an exception, and never for what hardcore blocks always cover.
pub(super) fn path_exceptions(
    configs: &[&BlockConfig],
    custom_lists: &[CustomList],
) -> Vec<String> {
    let blocking = || {
        configs
            .iter()
            .filter(|c| c.website_mode == WebsiteMode::Block)
    };
    let mut exceptions: BTreeSet<&String> = blocking()
        .flat_map(|c| &c.website_exceptions)
        .filter(|rule| is_path_or_wildcard_rule(rule))
        .collect();
    if exceptions.is_empty() {
        return Vec::new();
    }
    let hardcore = configs.iter().any(|c| c.lock == LockKind::Hardcore);
    let always = lists::get(HARDCORE_LIST).filter(|_| hardcore);
    let always = RuleSet::new(
        always
            .into_iter()
            .flat_map(|list| list.websites.iter().copied()),
    );
    let rules: Vec<_> = blocking()
        .map(|c| {
            let excepted = c.website_exceptions.iter().map(String::as_str);
            let denied = c.denied_websites(custom_lists).map(|(site, _)| site);
            (RuleSet::new(denied), RuleSet::new(excepted))
        })
        .collect();
    exceptions.retain(|rule| {
        let mut denying = rules
            .iter()
            .filter(|(denied, _)| denied.covers(rule))
            .peekable();
        !always.covers(rule)
            && denying.peek().is_some()
            && denying.all(|(_, excepted)| excepted.covers(rule))
    });
    exceptions.into_iter().cloned().collect()
}

fn add_meta(metas: &mut BTreeMap<String, BlockMeta>, site: &str, meta: &BlockMeta) {
    match metas.get_mut(site) {
        Some(existing) => existing.merge(meta),
        None => {
            metas.insert(site.into(), meta.clone());
        }
    }
}

fn add_missing(items: &mut Vec<String>, new: &[String]) {
    for item in new {
        if !items.contains(item) {
            items.push(item.clone());
        }
    }
}

impl Daemon {
    pub(super) fn build_plan(&mut self, now: f64) -> Arc<Plan> {
        let mut enforcing = HashSet::new();
        let mut on_break = HashSet::new();
        let mut active = HashSet::new();
        let mut locked = HashSet::new();
        let mut hardcore_wanted: f64 = 0.0;
        for b in self.p.blocks.clone() {
            hardcore_wanted = hardcore_wanted.max(b.hardcore_until(now).unwrap_or(0.0));
            if b.settings_locked(now, &self.boot_id) {
                locked.insert(b.id.clone());
            }
            self.announce(&b, now);
            if b.in_window(now) {
                let which = if b.on_break(now) {
                    &mut on_break
                } else {
                    &mut enforcing
                };
                which.insert(b.id.clone());
                active.insert(b.id);
            }
        }
        let block_tunnels = hardcore_wanted > 0.0;
        let hardcore_until = self.hardcore_cap(now, hardcore_wanted);
        let frozen = self.is_frozen(now);
        self.announce_freeze(frozen, now);

        let foreground_app_metering = self.p.settings.foreground_app_metering;
        let defer_firefox_url_filter = self.extension().defers_firefox_url_filter(now);
        let plan_changed = self.plan_dirty
            || enforcing != self.was_enforcing
            || locked != self.was_locked
            || frozen != self.was_frozen;
        self.was_enforcing = enforcing;
        self.was_active = active;
        self.was_on_break = on_break;
        self.was_locked = locked;
        self.was_frozen = frozen;
        if let Some(plan) = &self.cached_plan
            && !plan_changed
            && plan.hardcore_until == hardcore_until
            && plan.block_tunnels == block_tunnels
            && plan.foreground_app_metering == foreground_app_metering
            && plan.defer_firefox_url_filter == defer_firefox_url_filter
        {
            return Arc::clone(plan);
        }

        let mut plan = Plan {
            block_tunnels,
            hardcore_until,
            frozen,
            foreground_app_metering,
            defer_firefox_url_filter,
            ..Plan::default()
        };
        self.order_locked_sites(now);
        self.add_enforced(&mut plan, now);
        self.add_metered(&mut plan, now);

        // Hardcore blocks and website allowlists always get the network protections.
        let settings = &self.p.settings;
        let allowlist = !plan.allow_domains.is_empty();
        let always = plan.block_tunnels || allowlist;
        let websites = !plan.domains.is_empty() || allowlist;
        let metering = !plan.meter_websites.is_empty();
        plan.block_doh = (settings.block_doh || always) && (websites || metering);
        plan.https_filter = (settings.https_filter || always) && websites || metering;

        let plan = Arc::new(plan);
        self.cached_plan = Some(Arc::clone(&plan));
        self.plan_dirty = false;
        self.plan_generation += 1;
        plan
    }

    /// Tells about a block that is on or off now, or whose break started or
    /// ended, and keeps the history.
    fn announce(&mut self, b: &Block, now: f64) {
        let was_active = self.was_active.contains(&b.id);
        let was_on_break = self.was_on_break.contains(&b.id);
        let name = &b.config.name;
        let on_break = b.on_break(now);
        let by_hand = b.session_active(now);
        let limit = !on_break && b.usage_exhausted(now) && b.sched_window(now).is_none();
        let trigger = match (by_hand, limit) {
            (true, _) => SessionTrigger::Manual,
            (_, true) => SessionTrigger::UsageLimit,
            _ => SessionTrigger::Scheduled,
        };
        let (kind, title, body) = match b.window(now) {
            None if !was_active => return,
            None => {
                self.close_session(&b.id, now);
                let body = "Distractions are unblocked.".into();
                ("block_ended", format!("{name} is off"), body)
            }
            Some(_) if was_active && was_on_break == on_break => return,
            Some(_) if was_active && was_on_break => {
                let body = "Break is over. Time to focus.".into();
                ("break_ended", format!("{name} resumed"), body)
            }
            Some((_, end)) => {
                if self.open_session(&b.id, name, trigger, now) {
                    return;
                }
                if on_break {
                    let body = match break_resume_time(b, now) {
                        Some(until) => format!("Blocking resumes at {}.", format_time(until)),
                        None => "Blocking is paused for a break.".into(),
                    };
                    ("break_started", format!("{name} is on a break"), body)
                } else if trigger == SessionTrigger::UsageLimit {
                    let body = match format_time(end).as_str() {
                        "" => "Blocked until the limit starts over.".into(),
                        at => format!("Blocked until {at}."),
                    };
                    (
                        "usage_limit_reached",
                        format!("{name}: usage limit reached"),
                        body,
                    )
                } else {
                    (
                        "block_started",
                        format!("{name} is on"),
                        "Time to focus.".into(),
                    )
                }
            }
        };
        self.push_block_event(now, kind, title, body, Some((&b.id, name)));
    }

    fn announce_freeze(&mut self, frozen: bool, now: f64) {
        if frozen && !self.was_frozen {
            let trigger = SessionTrigger::Freeze;
            let resumed = self.open_session(FREEZE_SESSION_BLOCK_ID, "Freeze", trigger, now);
            if self.p.frozen_until <= now && !resumed {
                let body = "Your computer will stay locked until the scheduled freeze ends.";
                self.push_event(now, "frozen", "Scheduled freeze started", body);
            }
        } else if self.was_frozen && !frozen {
            self.close_session(FREEZE_SESSION_BLOCK_ID, now);
            self.push_event(
                now,
                "thawed",
                "Freeze is over",
                "Your computer is unlocked again.",
            );
        }
    }

    fn block_meta(&self, b: &Block, block_idx: usize, now: f64) -> BlockMeta {
        let settings = &self.p.settings;
        let quotes = &settings.block_quotes;
        let quote = quotes
            .get(block_idx % quotes.len().max(1))
            .map_or("", |quote| quote);
        let first = |texts: &[&str]| {
            let mut texts = texts.iter().map(|text| text.trim());
            texts.find(|text| !text.is_empty()).map(str::to_string)
        };
        BlockMeta {
            block_id: b.id.clone(),
            block_name: b.config.name.clone(),
            unblock_at: b.window(now).map(|w| w.1),
            break_available: b.allowance_left(now) >= MIN_BREAK_CHARGE
                && effective_break_cooldown_until(b, now) == 0.0,
            message: first(&[&b.config.block_message, &settings.block_message, quote]),
            redirect_url: first(&[&b.config.redirect_url, &settings.redirect_url]),
        }
    }

    /// Adds what the blocks that are on right now block.
    fn add_enforced(&self, plan: &mut Plan, now: f64) {
        let custom_lists = &self.p.custom_lists;
        let blocks = self.p.blocks.iter().enumerate();
        let blocks: Vec<_> = blocks
            .filter(|(_, b)| self.was_enforcing.contains(&b.id))
            .collect();
        let configs: Vec<_> = blocks.iter().map(|(_, b)| &*b.config).collect();
        let exceptions = path_exceptions(&configs, custom_lists);
        let mut own = HashSet::new();
        for (idx, b) in blocks {
            let cfg = &*b.config;
            let name = || cfg.name.clone();
            plan.apps
                .block
                .extend(cfg.effective_apps().into_iter().map(|app| (app, name())));
            plan.apps
                .allow_only
                .extend(cfg.allowed_apps().map(|apps| (apps.to_vec(), name())));
            plan.window_titles
                .extend(cfg.window_titles.iter().map(|t| (t.clone(), name())));
            let meta = self.block_meta(b, idx, now);
            for (site, is_own) in cfg.denied_websites(custom_lists) {
                if is_own {
                    own.insert(site);
                }
                if is_bare_domain_rule(site) {
                    plan.domains.insert(site.into());
                    add_meta(&mut plan.domain_meta, site, &meta);
                } else {
                    add_meta(&mut plan.browser_rule_meta, site, &meta);
                }
            }
            add_missing(&mut plan.extension_url_patterns, &cfg.url_patterns);
            for pattern in &cfg.url_patterns {
                let metas = &mut plan.extension_pattern_meta;
                metas.entry(pattern.clone()).or_insert_with(|| meta.clone());
            }
            if cfg.website_mode == WebsiteMode::Block {
                let exceptions = &mut plan.extension_url_pattern_exceptions;
                add_missing(exceptions, &cfg.url_pattern_exceptions);
            }
            if let Some(allowed) = cfg.allowed_websites() {
                let (block_id, rules) = (b.id.clone(), allowed.to_vec());
                plan.allow_domains.push(ExtensionAllowlist {
                    block_id,
                    rules,
                    meta,
                });
            }
        }
        // Only browsers can make exceptions for a path, so they block its
        // domain, like one of the block's own rather than one of many on a list.
        for rule in &exceptions {
            for domain in domain_suffixes(website_rule_host(rule)) {
                if plan.domains.remove(domain) {
                    let meta = plan.domain_meta.remove(domain).unwrap_or_default();
                    plan.browser_rule_meta.insert(domain.into(), meta);
                    own.insert(domain);
                }
            }
        }

        // Merge active Focus Coach Stage 3 hard blocks (ephemeral for this session).
        let (coach_domains, coach_apps, coach_until, coach_intent) = self.coach_hard_blocks();
        if !coach_domains.is_empty() || !coach_apps.is_empty() {
            let coach_meta = BlockMeta {
                block_id: "coach".into(),
                block_name: "Focus Coach".into(),
                unblock_at: coach_until,
                break_available: false,
                message: coach_intent.map(|i| format!("Fokus-Ziel: {i}")),
                redirect_url: None,
            };
            for domain in &coach_domains {
                plan.domains.insert(domain.clone());
                add_meta(&mut plan.domain_meta, domain, &coach_meta);
            }
            for app in &coach_apps {
                plan.apps.block.push((app.clone(), "Focus Coach".into()));
            }
        }

        // Stable: the rest stays in alphabetical order.
        let locked_at = |site: &String| {
            let order = self.p.lock_order.get(site);
            order.copied().unwrap_or(u64::MAX)
        };
        plan.priority = plan.domains.iter().cloned().collect();
        plan.priority.sort_by_cached_key(locked_at);
        let denied: BTreeSet<_> = plan
            .domains
            .iter()
            .chain(plan.browser_rule_meta.keys())
            .collect();
        let rules = RuleSet::new(denied.iter().map(|site| site.as_str()));
        let allowed = plan.allow_domains.iter().map(|allow| &allow.rules);
        let sets: Vec<_> = allowed
            .clone()
            .map(|rules| RuleSet::new(rules.iter().map(String::as_str)))
            .collect();
        let mut allowed: Vec<String> = allowed
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|site| !rules.covers(site) && sets.iter().all(|set| set.covers(site)))
            .cloned()
            .collect();
        allowed.sort_by_cached_key(locked_at);
        // Browsers only take so many rules: the ones from lists come last.
        plan.browser_priority = denied.into_iter().cloned().collect();
        plan.browser_priority.sort_by_cached_key(|site| {
            let from_list = is_bare_domain_rule(site)
                && !own.contains(site.as_str())
                && !coach_domains.contains(site.as_str());
            (from_list, locked_at(site))
        });
        plan.allowed_priority = allowed;
        plan.browser_exceptions = exceptions;
    }

    /// Adds what counts for the usage limits of blocks that aren't on.
    fn add_metered(&self, plan: &mut Plan, now: f64) {
        let blocks = self.p.blocks.iter().filter(|b| {
            b.usage_limit_active()
                && !b.usage_exhausted(now)
                && !self.was_enforcing.contains(&b.id)
                && !self.was_on_break.contains(&b.id)
        });
        for b in blocks {
            let (id, cfg) = (&b.id, &b.config);
            if self.caps.apps {
                let apps = cfg.effective_apps();
                if !apps.is_empty() {
                    plan.meter_apps.block.push((id.clone(), apps));
                }
                let allowed = cfg.allowed_apps().map(|apps| (id.clone(), apps.to_vec()));
                plan.meter_apps.allow_only.extend(allowed);
            }
            if !self.caps.https_filter {
                continue;
            }
            let denied = cfg
                .denied_websites(&self.p.custom_lists)
                .map(|(site, _)| site);
            let (block_id, block_name) = (id.clone(), cfg.name.clone());
            let meta = BlockMeta {
                block_id,
                block_name,
                ..BlockMeta::default()
            };
            let allowed = cfg.allowed_websites();
            let rules = WebRules {
                blocked: denied
                    .filter(|s| is_bare_domain_rule(s))
                    .map(str::to_string)
                    .collect(),
                allowlists: allowed
                    .map(|sites| AllowlistRule::new(id, sites, &meta))
                    .into_iter()
                    .collect(),
            };
            if rules.is_active() {
                plan.meter_websites.insert(id.clone(), rules);
            }
        }
    }

    /// Numbers the websites of locked blocks in the order they were first
    /// locked, and forgets those no locked block has any more (see
    /// [`Plan::priority`]). A block protected until a date counts while it
    /// isn't running too: websites added to it then must still go behind
    /// the ones it had.
    pub(super) fn order_locked_sites(&mut self, now: f64) {
        let Persisted {
            blocks,
            custom_lists,
            lock_order,
            next_lock_order,
            ..
        } = &mut self.p;
        let mut locked = HashSet::new();
        let mut new = Vec::new();
        for b in blocks
            .iter()
            .filter(|b| b.settings_locked(now, &self.boot_id))
        {
            // What comes from a list goes last.
            let denied = b.config.denied_websites(custom_lists);
            let denied = denied.map(|(site, own)| (is_bare_domain_rule(site) && !own, site));
            let allowed = b.config.allowed_websites().into_iter().flatten();
            let allowed = allowed.map(|site| (false, site.as_str()));
            for (_, site) in denied.chain(allowed).collect::<BTreeSet<_>>() {
                if locked.insert(site) && !lock_order.contains_key(site) {
                    new.push(site);
                }
            }
        }
        let is_gone = |site: &String| !locked.contains(site.as_str());
        if new.is_empty()
            && !lock_order.keys().any(is_gone)
            && (*next_lock_order == 0 || !locked.is_empty())
        {
            return;
        }
        let order = Arc::make_mut(lock_order);
        for site in new {
            order.insert(site.into(), *next_lock_order);
            *next_lock_order += 1;
        }
        order.retain(|site, _| !is_gone(site));
        if order.is_empty() {
            *next_lock_order = 0;
        }
        self.config_dirty = true;
    }
}
