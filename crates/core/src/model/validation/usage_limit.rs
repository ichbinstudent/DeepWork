use std::ops::ControlFlow;

use crate::model::{AppMode, BlockConfig, CustomList};
use crate::protocol::Capabilities;

use super::website::is_bare_domain_rule;

/// Which rules of a block a usage limit can time on this system. The others
/// are only blocked once the limit is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsageLimitMeterability {
    /// Whether this system can time apps and whole websites.
    pub times_apps: bool,
    pub times_websites: bool,
    /// The kinds of rules that the block has: apps, or only some allowed ones;
    /// whole websites, or only some allowed ones; websites with a path; and
    /// the others, which can never be timed.
    pub apps: bool,
    pub websites: bool,
    pub paths: bool,
    pub url_patterns: bool,
    pub window_titles: bool,
}

impl UsageLimitMeterability {
    /// Whether anything can be timed on this system.
    pub fn platform_supported(self) -> bool {
        self.times_apps || self.times_websites
    }

    pub fn meters_apps(self) -> bool {
        self.times_apps && self.apps
    }

    pub fn meters_websites(self) -> bool {
        self.times_websites && self.websites
    }

    pub fn has_meterable_rules(self) -> bool {
        self.meters_apps() || self.meters_websites()
    }

    pub fn has_any_rules(self) -> bool {
        self.apps || self.websites || self.has_browser_or_title_rules()
    }

    fn has_browser_or_title_rules(self) -> bool {
        self.paths || self.url_patterns || self.window_titles
    }

    /// Why this block can't have a usage limit on `os`, if it can't.
    pub fn unsupported_reason(self, os: &str) -> Option<String> {
        if self.has_meterable_rules() {
            return None;
        }
        let what = match (self.times_apps, self.times_websites) {
            (false, false) => {
                return Some(format!(
                    "Automatic usage limits aren't available on {os} yet."
                ));
            }
            (true, true) => "an app or a whole website (like reddit.com)",
            (true, false) => "an app",
            (false, true) => "a whole website (like reddit.com)",
        };
        if !self.has_any_rules() {
            return Some(format!(
                "Add at least {what} before turning on a usage limit."
            ));
        }
        // The kind that this system can't time.
        let missing = if self.websites { "website" } else { "app" };
        let mut reason = String::new();
        if !self.has_browser_or_title_rules() {
            reason = format!("Automatic {missing} usage limits aren't available on {os} yet. ");
        } else {
            if self.url_patterns && !self.paths && !self.window_titles {
                reason += "URL pattern rules enforce through the companion browser extension and";
            } else {
                let kinds = [
                    (self.paths, "URL path"),
                    (self.paths, "wildcard"),
                    (self.url_patterns, "extension URL pattern"),
                    (self.window_titles, "window title"),
                ];
                reason += &list(kinds.map(|(there, kind)| there.then(|| kind.to_string())));
                reason += " rules";
            }
            reason += " don't support usage metering. ";
            if self.apps || self.websites {
                let missing = list([Some(missing.to_string())]);
                reason += &format!("{missing} usage metering isn't available on {os} yet. ");
            }
        }
        Some(format!("{reason}Add {what} to turn on a usage limit."))
    }

    /// What a usage limit times if that isn't everything in this block.
    pub fn mixed_notice(self, os: &str) -> Option<String> {
        let metered = match (self.meters_apps(), self.meters_websites()) {
            (true, true) => "Apps and whole websites",
            (true, false) => "Apps",
            (false, true) => "Whole websites",
            (false, false) => return None,
        };
        let others = [
            (self.websites && !self.times_websites).then(|| format!("websites (on {os})")),
            (self.apps && !self.times_apps).then(|| format!("apps (on {os})")),
            self.paths
                .then(|| "URL path and wildcard rules".to_string()),
            self.url_patterns.then(|| "URL pattern rules".to_string()),
            self.window_titles.then(|| "window title rules".to_string()),
        ];
        others.iter().any(Option::is_some).then(|| {
            format!(
                "{metered} count toward the limit. {} can't be timed, so they're blocked only \
                 once the limit is reached.",
                list(others)
            )
        })
    }
}

/// A list at the start of a sentence.
fn list<const N: usize>(items: [Option<String>; N]) -> String {
    let mut text = crate::english_list(&items.into_iter().flatten().collect::<Vec<_>>());
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

/// Which rules of `cfg` a usage limit can time, as the daemon does it.
pub fn classify_usage_limit_meterability(
    cfg: &BlockConfig,
    custom_lists: &[CustomList],
    caps: &Capabilities,
) -> UsageLimitMeterability {
    let mut found = UsageLimitMeterability {
        times_apps: caps.apps && caps.usage_limit_apps,
        times_websites: caps.https_filter && caps.usage_limit_websites,
        apps: cfg.app_mode == AppMode::Allow || !cfg.effective_apps().is_empty(),
        websites: cfg.allowed_websites().is_some(),
        paths: false,
        url_patterns: !cfg.url_patterns.is_empty(),
        window_titles: !cfg.window_titles.is_empty(),
    };
    let _ = cfg.try_visit_effective_websites_tagged(custom_lists, |site, _| {
        let whole = is_bare_domain_rule(site);
        found.websites |= whole;
        found.paths |= !whole;
        let done = found.websites && found.paths;
        if done {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}
