use std::collections::{BTreeMap, HashMap};
use std::sync::MutexGuard;

use deepwork_core::model::is_bare_domain_rule;
use deepwork_core::protocol::{ExtensionState, ExtensionStatus};
use deepwork_core::{Held, parse_semver};

use super::Daemon;

/// Seconds a companion browser extension heartbeat remains fresh before the
/// daemon considers the extension disconnected and restores full browser
/// enterprise URL blocking policies.
pub(crate) const EXTENSION_HEARTBEAT_TTL: f64 = 20.0;

/// Seconds during which an in-tab block page rendered by the extension
/// suppresses duplicate `site_blocked` desktop notifications for the same host.
pub(crate) const EXTENSION_RENDER_DEDUP_WINDOW: f64 = 15.0;

const FIREFOX: &str = "Firefox";

/// Upper bound on tracked recent extension block-page renders.
const MAX_RECENT_RENDERS: usize = 128;

#[derive(Debug, Default)]
struct Heartbeat {
    at: f64,
    version: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct ExtensionTracker {
    /// Latest heartbeat by browser name (empty for an unknown browser).
    last_seen: BTreeMap<&'static str, Heartbeat>,
    recent_renders: HashMap<String, f64>,
}

fn is_fresh(ts: f64, now: f64, ttl: f64) -> bool {
    now.is_finite() && ts.is_finite() && (now - ts).abs() <= ttl
}

fn browser_name(reported: Option<&str>) -> &'static str {
    let reported = reported.unwrap_or_default().trim().to_ascii_lowercase();
    match reported.as_str() {
        "chrome" => "Chrome",
        "edge" => "Edge",
        "brave" => "Brave",
        "vivaldi" => "Vivaldi",
        "opera" => "Opera",
        "chromium" => "Chromium",
        "firefox" | "gecko" | "librewolf" | "zen" => FIREFOX,
        _ => "",
    }
}

/// `www.` doesn't count.
fn normalize_host(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    host.strip_prefix("www.")
        .map_or(host.clone(), str::to_string)
}

impl ExtensionTracker {
    pub(super) fn record_heartbeat(
        &mut self,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) {
        let last = self.last_seen.entry(browser_name(browser)).or_default();
        last.at = now;
        if let Some(version) = version.map(str::trim).filter(|v| !v.is_empty()) {
            last.version = Some(version.chars().take(32).collect());
        }
    }

    fn record_block_rendered(&mut self, host: &str, now: f64) {
        let host = normalize_host(host);
        if host.is_empty() {
            return;
        }
        self.prune_renders(now);
        let renders = &mut self.recent_renders;
        if renders.len() >= MAX_RECENT_RENDERS && !renders.contains_key(&host) {
            let oldest = renders.iter().min_by(|a, b| a.1.total_cmp(b.1));
            let oldest = oldest.map(|(host, _)| host.clone()).unwrap_or_default();
            renders.remove(&oldest);
        }
        renders.insert(host, now);
    }

    pub(super) fn was_rendered(&mut self, host: &str, now: f64) -> bool {
        self.prune_renders(now);
        let host = normalize_host(host);
        self.recent_renders.contains_key(&host)
    }

    /// Only Firefox needs its filter out of the way. In Chromium the extension
    /// replaces the browser's own message, so the policy keeps protecting
    /// private windows and browsers without the extension.
    pub(super) fn defers_firefox_url_filter(&self, now: f64) -> bool {
        let seen = self.last_seen.get(FIREFOX);
        seen.is_some_and(|last| is_fresh(last.at, now, EXTENSION_HEARTBEAT_TTL))
    }

    pub(super) fn status(&self, now: f64) -> ExtensionStatus {
        let seen = self.last_seen.iter();
        let fresh: Vec<_> = seen
            .filter(|(_, last)| is_fresh(last.at, now, EXTENSION_HEARTBEAT_TTL))
            .collect();
        let names = fresh.iter().map(|(name, _)| name.to_string());
        let versions = fresh.iter().filter_map(|(_, last)| last.version.clone());
        let last_seen = self.last_seen.values().map(|last| last.at);
        ExtensionStatus {
            connected: !fresh.is_empty(),
            browsers: names.filter(|name| !name.is_empty()).collect(),
            version: versions.min_by_key(|version| parse_semver(version)),
            last_seen_secs: last_seen.fold(0.0, f64::max) as u64,
        }
    }

    fn prune_renders(&mut self, now: f64) {
        self.recent_renders
            .retain(|_, ts| is_fresh(*ts, now, EXTENSION_RENDER_DEDUP_WINDOW));
    }
}

impl Daemon {
    pub(super) fn extension(&self) -> MutexGuard<'_, ExtensionTracker> {
        self.extension.lock().held()
    }

    pub(super) fn record_extension_block_rendered(
        &self,
        host: &str,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) {
        let mut extension = self.extension();
        extension.record_heartbeat(browser, version, now);
        extension.record_block_rendered(host, now);
    }

    pub(super) fn extension_state(
        &self,
        now: f64,
        browser: Option<&str>,
        version: Option<&str>,
    ) -> ExtensionState {
        self.extension().record_heartbeat(browser, version, now);
        let mut state = ExtensionState {
            now,
            plan_generation: self.plan_generation,
            coach: self.coach_extension_state(browser),
            ..ExtensionState::default()
        };
        let Some(plan) = &self.cached_plan else {
            return state;
        };
        state.blocked_rules = plan.effective_browser_priority().to_vec();
        state.exceptions.clone_from(&plan.browser_exceptions);
        state.url_patterns.clone_from(&plan.extension_url_patterns);
        state
            .url_pattern_exceptions
            .clone_from(&plan.extension_url_pattern_exceptions);
        state.allowlists.clone_from(&plan.allow_domains);
        state.domain_meta.clone_from(&plan.domain_meta);
        for (rule, meta) in &plan.browser_rule_meta {
            let metas = match is_bare_domain_rule(rule) {
                true => &mut state.domain_meta,
                false => &mut state.rule_meta,
            };
            metas.entry(rule.clone()).or_insert_with(|| meta.clone());
        }
        for (rule, meta) in &plan.extension_pattern_meta {
            let meta = || meta.clone();
            state.rule_meta.entry(rule.clone()).or_insert_with(meta);
        }
        state.active = !state.blocked_rules.is_empty()
            || !state.allowlists.is_empty()
            || !state.url_patterns.is_empty();
        state
    }
}
