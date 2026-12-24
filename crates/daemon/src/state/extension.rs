use std::collections::{BTreeMap, HashMap};

use deepwork_core::protocol::{
    ExtensionAllowlist, ExtensionBlockMeta, ExtensionState, ExtensionStatus,
};

use crate::webfilter::BlockMeta;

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
pub(super) struct ExtensionTracker {
    /// Latest heartbeat by browser name (empty for an unknown browser).
    last_seen: BTreeMap<&'static str, f64>,
    version: Option<String>,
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

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn strip_www(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

fn block_meta_to_ext(meta: &BlockMeta) -> ExtensionBlockMeta {
    ExtensionBlockMeta {
        block_id: meta.block_id.clone(),
        block_name: meta.block_name.clone(),
        unblock_at: meta.unblock_at,
        break_available: meta.break_available,
        message: meta.message.clone(),
        redirect_url: meta.redirect_url.clone(),
    }
}

impl ExtensionTracker {
    pub(super) fn record_heartbeat(
        &mut self,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) {
        if !now.is_finite() {
            return;
        }
        self.last_seen.insert(browser_name(browser), now);
        if let Some(v) = version.map(str::trim).filter(|s| !s.is_empty()) {
            let trimmed: String = v.chars().take(32).collect();
            self.version = Some(trimmed);
        }
    }

    pub(super) fn record_block_rendered(
        &mut self,
        host: &str,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) {
        self.record_heartbeat(browser, version, now);
        if !now.is_finite() {
            return;
        }
        let norm = normalize_host(host);
        if norm.is_empty() {
            return;
        }
        self.prune_renders(now);
        if self.recent_renders.len() >= MAX_RECENT_RENDERS
            && !self.recent_renders.contains_key(&norm)
            && let Some(oldest_key) = self
                .recent_renders
                .iter()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map(|(k, _)| k.clone())
        {
            self.recent_renders.remove(&oldest_key);
        }
        self.recent_renders.insert(norm, now);
    }

    pub(super) fn was_rendered(&mut self, host: &str, now: f64) -> bool {
        if !now.is_finite() || self.recent_renders.is_empty() {
            return false;
        }
        self.prune_renders(now);
        let norm = normalize_host(host);
        if norm.is_empty() {
            return false;
        }
        if self.recent_renders.contains_key(&norm) {
            return true;
        }
        let bare = strip_www(&norm);
        self.recent_renders.keys().any(|k| strip_www(k) == bare)
    }

    /// Only Firefox needs its filter out of the way. In Chromium the extension
    /// replaces the browser's own message, so the policy keeps protecting
    /// private windows and browsers without the extension.
    pub(super) fn defers_firefox_url_filter(&self, now: f64) -> bool {
        self.last_seen
            .get(FIREFOX)
            .is_some_and(|ts| is_fresh(*ts, now, EXTENSION_HEARTBEAT_TTL))
    }

    pub(super) fn status(&self, now: f64) -> ExtensionStatus {
        let fresh: Vec<&str> = self
            .last_seen
            .iter()
            .filter(|(_, ts)| is_fresh(**ts, now, EXTENSION_HEARTBEAT_TTL))
            .map(|(name, _)| *name)
            .collect();
        let connected = !fresh.is_empty();
        let browsers = fresh
            .into_iter()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        let last_seen_secs = self.last_seen.values().copied().fold(0.0_f64, f64::max) as u64;

        ExtensionStatus {
            connected,
            browsers,
            version: if connected {
                self.version.clone()
            } else {
                None
            },
            last_seen_secs,
        }
    }

    fn prune_renders(&mut self, now: f64) {
        self.recent_renders
            .retain(|_, ts| is_fresh(*ts, now, EXTENSION_RENDER_DEDUP_WINDOW));
    }
}

impl Daemon {
    pub(super) fn defers_firefox_url_filter(&self, now: f64) -> bool {
        self.extension
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .defers_firefox_url_filter(now)
    }

    pub(super) fn extension_status(&self, now: f64) -> ExtensionStatus {
        self.extension
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status(now)
    }

    pub(super) fn record_extension_block_rendered(
        &self,
        host: &str,
        browser: Option<&str>,
        version: Option<&str>,
        now: f64,
    ) {
        self.extension
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_block_rendered(host, browser, version, now);
    }

    pub(super) fn was_rendered_by_extension(&self, host: &str, now: f64) -> bool {
        self.extension
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .was_rendered(host, now)
    }

    pub(super) fn extension_state(
        &self,
        now: f64,
        browser: Option<&str>,
        version: Option<&str>,
    ) -> ExtensionState {
        self.extension
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_heartbeat(browser, version, now);

        let Some(plan) = self.cached_plan.as_ref() else {
            return ExtensionState {
                now,
                active: false,
                plan_generation: self.plan_generation,
                ..ExtensionState::default()
            };
        };

        let blocked_rules = plan.effective_browser_priority().to_vec();
        let exceptions = plan.browser_exceptions.clone();
        let url_patterns = plan.extension_url_patterns.clone();
        let url_pattern_exceptions = plan.extension_url_pattern_exceptions.clone();
        let allowlists: Vec<ExtensionAllowlist> = plan
            .allow_domains
            .iter()
            .map(|allow| ExtensionAllowlist {
                block_id: allow.block_id.clone(),
                rules: if allow.rules.is_empty() {
                    allow.domains.iter().cloned().collect()
                } else {
                    allow.rules.iter().cloned().collect()
                },
                meta: block_meta_to_ext(&allow.meta),
            })
            .collect();
        let mut domain_meta: BTreeMap<String, ExtensionBlockMeta> = plan
            .domain_meta
            .iter()
            .map(|(k, v)| (k.clone(), block_meta_to_ext(v)))
            .collect();
        let mut rule_meta: BTreeMap<String, ExtensionBlockMeta> = BTreeMap::new();
        for (k, v) in &plan.browser_rule_meta {
            let ext_meta = block_meta_to_ext(v);
            if deepwork_core::model::is_bare_domain_rule(k) {
                domain_meta.entry(k.clone()).or_insert(ext_meta);
            } else {
                rule_meta.insert(k.clone(), ext_meta);
            }
        }
        for (k, v) in &plan.extension_pattern_meta {
            rule_meta
                .entry(k.clone())
                .or_insert_with(|| block_meta_to_ext(v));
        }
        let active =
            !blocked_rules.is_empty() || !allowlists.is_empty() || !url_patterns.is_empty();

        ExtensionState {
            now,
            active,
            plan_generation: self.plan_generation,
            blocked_rules,
            exceptions,
            url_patterns,
            url_pattern_exceptions,
            allowlists,
            domain_meta,
            rule_meta,
        }
    }
}
