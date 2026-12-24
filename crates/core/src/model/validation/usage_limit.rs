use std::ops::ControlFlow;

use crate::model::{AppMode, BlockConfig, CustomList};
use crate::protocol::Capabilities;

use super::website::is_bare_domain_rule;

/// Rule-level classification of what a block can and cannot meter for a daily
/// usage limit on the current platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsageLimitMeterability {
    /// Whether the platform supports automatic application usage metering.
    pub platform_supports_apps: bool,
    /// Whether the platform supports automatic website usage metering.
    pub platform_supports_websites: bool,
    /// Whether the block has any app rules (blocked apps, filter-list apps, or app allowlist).
    pub has_app_rules: bool,
    /// Whether the block has any bare-domain website rules (after exceptions) or website allowlist mode.
    pub has_bare_domain_rules: bool,
    /// Whether the block has any URL path or wildcard website rules (never metered).
    pub has_path_or_wildcard_rules: bool,
    /// Whether the block has any extension-enforced URL pattern rules (never metered).
    pub has_url_pattern_rules: bool,
    /// Whether the block has any window-title rules (never metered).
    pub has_window_title_rules: bool,
}

impl UsageLimitMeterability {
    /// Whether the platform supports at least one kind of automatic usage metering.
    pub fn platform_supported(self) -> bool {
        self.platform_supports_apps || self.platform_supports_websites
    }

    /// Whether app rules in this block count toward the daily usage timer.
    pub fn meters_apps(self) -> bool {
        self.platform_supports_apps && self.has_app_rules
    }

    /// Whether website rules in this block count toward the daily usage timer.
    pub fn meters_websites(self) -> bool {
        self.platform_supports_websites && self.has_bare_domain_rules
    }

    /// Whether at least one rule in this block can be metered on this platform.
    pub fn has_meterable_rules(self) -> bool {
        self.meters_apps() || self.meters_websites()
    }

    /// Whether the block has app rules that cannot be metered on this platform.
    pub fn has_unmetered_apps(self) -> bool {
        !self.platform_supports_apps && self.has_app_rules
    }

    /// Whether the block has bare-domain/allowlist website rules that cannot be metered on this platform.
    pub fn has_unmetered_bare_domains(self) -> bool {
        !self.platform_supports_websites && self.has_bare_domain_rules
    }

    /// Whether the block contains any rule that does not count toward the daily usage timer.
    pub fn has_unmetered_rules(self) -> bool {
        self.has_unmetered_apps()
            || self.has_unmetered_bare_domains()
            || self.has_path_or_wildcard_rules
            || self.has_url_pattern_rules
            || self.has_window_title_rules
    }

    /// Whether the block contains any blocking rules at all.
    pub fn has_any_rules(self) -> bool {
        self.has_app_rules
            || self.has_bare_domain_rules
            || self.has_path_or_wildcard_rules
            || self.has_url_pattern_rules
            || self.has_window_title_rules
    }

    /// Whether the block mixes meterable rules with unmetered rules.
    pub fn is_mixed(self) -> bool {
        self.has_meterable_rules() && self.has_unmetered_rules()
    }

    /// Plain-language reason why a daily usage limit cannot be enabled for this
    /// block on `os`, or `None` if at least one rule is meterable.
    pub fn unsupported_reason(self, os: &str) -> Option<String> {
        if self.has_meterable_rules() {
            return None;
        }
        if !self.platform_supported() {
            return Some(format!(
                "Automatic daily usage limits aren't available on {os} yet."
            ));
        }
        let add_hint = match (self.platform_supports_apps, self.platform_supports_websites) {
            (true, true) => "an app or a whole website (like reddit.com)",
            (true, false) => "an app",
            (false, true) => "a whole website (like reddit.com)",
            (false, false) => unreachable!(),
        };
        if !self.has_any_rules() {
            return Some(format!(
                "Add at least {add_hint} before turning on a daily usage limit."
            ));
        }

        let reason = match (
            self.has_unmetered_bare_domains(),
            self.has_unmetered_apps(),
            self.has_path_or_wildcard_rules,
            self.has_url_pattern_rules,
            self.has_window_title_rules,
        ) {
            (true, false, false, false, false) => format!(
                "Automatic website usage limits aren't available on {os} yet. Add {add_hint} to turn on a daily usage limit."
            ),
            (false, true, false, false, false) => format!(
                "Automatic app usage limits aren't available on {os} yet. Add {add_hint} to turn on a daily usage limit."
            ),
            (unmetered_web, unmetered_app, path, url_pattern, title) => {
                build_combined_unsupported_reason(
                    os,
                    add_hint,
                    unmetered_web,
                    unmetered_app,
                    path,
                    url_pattern,
                    title,
                )
            }
        };
        Some(reason)
    }

    /// Plain-language inline notice when a block mixes meterable and unmetered
    /// rules, naming what counts toward the daily timer and explaining when
    /// unmetered rules activate.
    pub fn mixed_notice(self, os: &str) -> Option<String> {
        if !self.is_mixed() {
            return None;
        }
        let metered = match (self.meters_apps(), self.meters_websites()) {
            (true, true) => "Apps and whole websites",
            (true, false) => "Apps",
            (false, true) => "Whole websites",
            (false, false) => return None,
        };
        let mut unmetered: Vec<String> = Vec::new();
        if self.has_unmetered_bare_domains() {
            unmetered.push(format!("websites (not metered on {os})"));
        }
        if self.has_unmetered_apps() {
            unmetered.push(format!("apps (not metered on {os})"));
        }
        if self.has_path_or_wildcard_rules {
            unmetered.push("URL path and wildcard rules".to_string());
        }
        if self.has_url_pattern_rules {
            unmetered.push("URL pattern rules (enforced via the browser extension)".to_string());
        }
        if self.has_window_title_rules {
            unmetered.push("window title rules".to_string());
        }
        let unmetered_text = capitalize_first(&join_list(&unmetered));
        Some(format!(
            "{metered} count toward the daily limit. {unmetered_text} aren't metered and activate only after the limit is reached."
        ))
    }
}

fn build_combined_unsupported_reason(
    os: &str,
    add_hint: &str,
    unmetered_web: bool,
    unmetered_app: bool,
    path: bool,
    url_pattern: bool,
    title: bool,
) -> String {
    let mut sentences = Vec::new();
    match (path, url_pattern, title) {
        (true, false, true) => sentences.push(
            "URL path, wildcard, and window title rules don't support usage metering.".to_string(),
        ),
        (true, false, false) => {
            sentences.push("URL path and wildcard rules don't support usage metering.".to_string())
        }
        (false, false, true) => {
            sentences.push("Window title rules don't support usage metering.".to_string())
        }
        (false, true, false) => sentences.push(
            "URL pattern rules enforce through the companion browser extension and don't support usage metering."
                .to_string(),
        ),
        (true, true, false) => sentences.push(
            "URL path, wildcard, and extension URL pattern rules don't support usage metering."
                .to_string(),
        ),
        (false, true, true) => sentences.push(
            "Extension URL pattern and window title rules don't support usage metering.".to_string(),
        ),
        (true, true, true) => sentences.push(
            "URL path, wildcard, extension URL pattern, and window title rules don't support usage metering."
                .to_string(),
        ),
        (false, false, false) => {}
    }
    if unmetered_web {
        sentences.push(format!(
            "Website usage metering isn't available on {os} yet."
        ));
    }
    if unmetered_app {
        sentences.push(format!("App usage metering isn't available on {os} yet."));
    }
    sentences.push(format!("Add {add_hint} to turn on a daily usage limit."));
    sentences.join(" ")
}

fn join_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            for ch in first.to_uppercase() {
                out.push(ch);
            }
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

/// Classify every rule in `cfg` against `caps` to determine what can and cannot
/// be metered for a daily usage limit.
///
/// Mirrors the daemon's `populate_metered_targets` logic so daemon validation
/// and GUI feedback always agree.
pub fn classify_usage_limit_meterability(
    cfg: &BlockConfig,
    custom_lists: &[CustomList],
    caps: &Capabilities,
) -> UsageLimitMeterability {
    let platform_supports_apps = caps.apps && caps.usage_limit_apps;
    let platform_supports_websites = caps.https_filter && caps.usage_limit_websites;

    let effective_lists = cfg.effective_lists();
    let has_app_rules = cfg.app_mode == AppMode::Allow
        || !cfg.apps.is_empty()
        || effective_lists.iter().any(|l| !l.apps.is_empty());
    let has_window_title_rules = !cfg.window_titles.is_empty();
    let has_url_pattern_rules = !cfg.url_patterns.is_empty();

    let mut has_bare_domain_rules = cfg.allowed_websites().is_some();
    let mut has_path_or_wildcard_rules = false;

    let _ = cfg.try_visit_effective_websites_tagged(custom_lists, |site, _| {
        if is_bare_domain_rule(site) {
            has_bare_domain_rules = true;
        } else {
            has_path_or_wildcard_rules = true;
        }
        if has_bare_domain_rules && has_path_or_wildcard_rules {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });

    UsageLimitMeterability {
        platform_supports_apps,
        platform_supports_websites,
        has_app_rules,
        has_bare_domain_rules,
        has_path_or_wildcard_rules,
        has_url_pattern_rules,
        has_window_title_rules,
    }
}
