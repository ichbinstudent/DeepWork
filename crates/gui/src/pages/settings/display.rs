//! Pure display models and OS limits for the Settings page.

use deepwork_core::diagnostics::browser_state_label;
use deepwork_core::model::Settings;
use deepwork_core::protocol::{
    BrowserEnforcementState, BrowserPolicyStatus, Capabilities, ExtensionStatus, NetStatus, Status,
};

use crate::util::plural;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FirewallStatusDisplay {
    pub(super) icon: &'static str,
    pub(super) text: String,
    pub(super) state_key: String,
    pub(super) spoken: String,
    pub(super) priority: gtk::AccessibleAnnouncementPriority,
    pub(super) alert: bool,
}

pub(super) fn firewall_status_display(
    net: &NetStatus,
    settings: &Settings,
    os: &str,
) -> FirewallStatusDisplay {
    if !net.firewall_available && os != "Linux" {
        let text = format!("Not available on {os} yet");
        FirewallStatusDisplay {
            icon: "dialog-warning-symbolic",
            text,
            state_key: "unavailable_os".to_string(),
            spoken: format!("Website protection is not available on {os} yet."),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else if !net.firewall_available {
        FirewallStatusDisplay {
            icon: "dialog-warning-symbolic",
            text: "Not available: system firewall support isn't set up for the DeepWork service"
                .to_string(),
            state_key: "unavailable_firewall".to_string(),
            spoken: "Website protection isn't available because system firewall support isn't \
                     set up for the DeepWork service."
                .to_string(),
            priority: gtk::AccessibleAnnouncementPriority::High,
            alert: false,
        }
    } else if net.error.is_some() {
        FirewallStatusDisplay {
            icon: "dialog-warning-symbolic",
            text: "Extra website protection couldn't be started. Check the DeepWork service logs \
                   or restart the service."
                .to_string(),
            state_key: "error".to_string(),
            spoken: "Firewall error: extra website protection couldn't be started. Check the \
                     DeepWork service logs or restart the service."
                .to_string(),
            priority: gtk::AccessibleAnnouncementPriority::High,
            alert: true,
        }
    } else if net.filtering {
        let doh_suffix = if net.doh_blocked {
            " and blocking encrypted DNS"
        } else {
            ""
        };
        FirewallStatusDisplay {
            icon: "security-high-symbolic",
            text: format!(
                "Filtering web traffic{doh_suffix} · {} connections refused so far",
                net.filtered_connections
            ),
            state_key: format!("filtering:{}", net.doh_blocked),
            spoken: format!("Filtering web traffic{doh_suffix}."),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else if net.doh_blocked {
        FirewallStatusDisplay {
            icon: "security-medium-symbolic",
            text: "Blocking encrypted DNS".to_string(),
            state_key: "doh".to_string(),
            spoken: "Blocking encrypted DNS.".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else if settings.block_doh || (settings.https_filter && os == "Linux") {
        FirewallStatusDisplay {
            icon: "security-low-symbolic",
            text: "Waiting for the next website block".to_string(),
            state_key: "waiting".to_string(),
            spoken: "Waiting for the next website block.".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else {
        FirewallStatusDisplay {
            icon: "security-low-symbolic",
            text: "Off".to_string(),
            state_key: "off".to_string(),
            spoken: "Website protection is off.".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserRowDisplay {
    pub(crate) name: String,
    pub(crate) icon: &'static str,
    pub(crate) subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserProtectionDisplay {
    pub(crate) icon: &'static str,
    pub(crate) summary: String,
    pub(crate) rows: Vec<BrowserRowDisplay>,
    pub(crate) warnings: Vec<(String, String)>,
    pub(crate) state_key: String,
    pub(crate) spoken: String,
    pub(crate) priority: gtk::AccessibleAnnouncementPriority,
    pub(crate) alert: bool,
}

struct BrowserStatusSummary {
    icon: &'static str,
    summary: String,
    spoken: String,
    priority: gtk::AccessibleAnnouncementPriority,
    alert: bool,
}

fn format_truncation_detail(browser_family: &str, blocked: usize, allowed: usize) -> String {
    let mut parts = Vec::new();
    if blocked > 0 {
        parts.push(format!(
            "{} blocked {}",
            blocked,
            if blocked == 1 { "domain" } else { "domains" }
        ));
    }
    if allowed > 0 {
        parts.push(format!(
            "{} allowed {}",
            allowed,
            if allowed == 1 { "domain" } else { "domains" }
        ));
    }
    let joined = parts.join(" and ");
    let suffix = if blocked > 0 && allowed == 0 {
        " Remaining blocked sites are still covered by the hosts file."
    } else {
        ""
    };
    format!("{joined} exceed {browser_family}'s 1,000-entry policy limit.{suffix}")
}

fn browser_rows(bp: &BrowserPolicyStatus) -> Vec<BrowserRowDisplay> {
    bp.browsers
        .iter()
        .map(|entry| {
            let (icon, subtitle) = match entry.state {
                BrowserEnforcementState::Idle => ("security-low-symbolic", "Ready"),
                BrowserEnforcementState::Enforcing => ("security-high-symbolic", "Active"),
                BrowserEnforcementState::RestartRequired => (
                    "dialog-warning-symbolic",
                    "Restart required to apply updated rules",
                ),
                BrowserEnforcementState::SkippedNonAdmin => (
                    "dialog-warning-symbolic",
                    "Skipped: policy folder can be changed by non-administrators",
                ),
                BrowserEnforcementState::Error => {
                    ("dialog-warning-symbolic", "Couldn't update policy")
                }
                BrowserEnforcementState::Unknown => ("dialog-question-symbolic", "Unknown status"),
            };
            BrowserRowDisplay {
                name: entry.name.clone(),
                icon,
                subtitle: subtitle.to_string(),
            }
        })
        .collect()
}

fn browser_warnings(bp: &BrowserPolicyStatus) -> Vec<(String, String)> {
    let mut warnings = Vec::new();
    if bp.error.is_some() {
        warnings.push((
            "Policy update failed".to_string(),
            "DeepWork couldn't update one or more browser policies. Copy diagnostics or restart \
             the DeepWork service."
                .to_string(),
        ));
    }
    if bp.firefox_skipped_non_admin {
        warnings.push((
            "Firefox skipped".to_string(),
            "Firefox's policy folder can be changed by non-administrators, so DeepWork won't \
             write to it. Install Firefox in an administrator-owned folder to enable policies."
                .to_string(),
        ));
    }
    if bp.firefox_restart_required {
        warnings.push((
            "Restart Firefox".to_string(),
            "Firefox reads policies only at startup. Restart Firefox to enforce the updated \
             website block."
                .to_string(),
        ));
    }
    if bp.firefox_restart_to_unblock {
        warnings.push((
            "Restart Firefox".to_string(),
            "The block is over, but Firefox was started during it and keeps it until it is \
             restarted."
                .to_string(),
        ));
    }
    if bp.firefox_exceptions_suppressed > 0 {
        let count = bp.firefox_exceptions_suppressed;
        let verb = if count == 1 { "was" } else { "were" };
        warnings.push((
            "Stricter Firefox rules active".to_string(),
            format!(
                "{} {verb} suppressed in Firefox because native Firefox policies cannot express \
                 allow-parent-minus-child-path rules. The stricter block is enforced.",
                plural(count, "exception", "exceptions"),
            ),
        ));
    }
    if bp.chromium_blocked_truncated > 0 || bp.chromium_allowed_truncated > 0 {
        warnings.push((
            "Chromium domain limit reached".to_string(),
            format_truncation_detail(
                "Chromium",
                bp.chromium_blocked_truncated,
                bp.chromium_allowed_truncated,
            ),
        ));
    }
    if bp.firefox_blocked_truncated > 0 || bp.firefox_allowed_truncated > 0 {
        warnings.push((
            "Firefox domain limit reached".to_string(),
            format_truncation_detail(
                "Firefox",
                bp.firefox_blocked_truncated,
                bp.firefox_allowed_truncated,
            ),
        ));
    }
    warnings
}

fn browser_state_key(bp: &BrowserPolicyStatus, caps: &Capabilities) -> String {
    let browser_sig: Vec<String> = bp
        .browsers
        .iter()
        .map(|b| format!("{}:{}", b.name, browser_state_label(b.state)))
        .collect();
    format!(
        "cap={}|err={}|skip={}|restart={},{}|ff_sup={}|trunc={},{},{},{}|b={}",
        caps.browser_policies,
        bp.error.is_some(),
        bp.firefox_skipped_non_admin,
        bp.firefox_restart_required,
        bp.firefox_restart_to_unblock,
        bp.firefox_exceptions_suppressed,
        bp.chromium_blocked_truncated,
        bp.chromium_allowed_truncated,
        bp.firefox_blocked_truncated,
        bp.firefox_allowed_truncated,
        browser_sig.join(",")
    )
}

fn browser_status_summary(bp: &BrowserPolicyStatus, caps: &Capabilities) -> BrowserStatusSummary {
    let has_truncation = bp.chromium_blocked_truncated > 0
        || bp.chromium_allowed_truncated > 0
        || bp.firefox_blocked_truncated > 0
        || bp.firefox_allowed_truncated > 0;
    let enforcing_count = bp
        .browsers
        .iter()
        .filter(|b| b.state == BrowserEnforcementState::Enforcing)
        .count();

    let (icon, summary, spoken, priority, alert) = if !caps.browser_policies {
        let summary = if caps.os.is_empty() {
            "Not available on this system".to_string()
        } else {
            format!("Not available on {} yet", caps.os)
        };
        let spoken = format!("Browser protection: {summary}.");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else if bp.error.is_some() {
        let summary =
            "Couldn't update browser policies. Copy diagnostics or restart the DeepWork service."
                .to_string();
        let spoken = format!("Browser protection error: {summary}");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::High,
            true,
        )
    } else if bp.firefox_skipped_non_admin {
        let summary =
            "Firefox was skipped because its policy folder can be changed by non-administrators"
                .to_string();
        let spoken = format!("Browser protection warning: {summary}.");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::High,
            true,
        )
    } else if bp.firefox_restart_required {
        let summary = "Restart Firefox to apply the updated website block".to_string();
        let spoken = format!("Browser protection notice: {summary}.");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::High,
            true,
        )
    } else if bp.firefox_restart_to_unblock {
        let summary = "Restart Firefox to open the websites that were blocked".to_string();
        let spoken = format!("Browser protection notice: {summary}.");
        (
            "dialog-information-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else if has_truncation {
        let summary = "Some domains exceed the 1,000-entry browser policy limit".to_string();
        let spoken = format!("Browser protection warning: {summary}.");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else if bp.firefox_exceptions_suppressed > 0 {
        let summary = "Firefox is enforcing stricter blocks for conflicting exceptions".to_string();
        let spoken = format!("Browser protection notice: {summary}.");
        (
            "dialog-warning-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else if bp.browsers.is_empty() {
        (
            "security-low-symbolic",
            "No supported browsers detected".to_string(),
            "Browser protection: no supported browsers detected.".to_string(),
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else if enforcing_count > 0 {
        let summary = format!(
            "Protecting {}",
            plural(enforcing_count, "browser", "browsers")
        );
        let spoken = format!("Browser protection active: {summary}.");
        (
            "security-high-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    } else {
        let summary = format!(
            "Ready · {} detected",
            plural(bp.browsers.len(), "browser", "browsers")
        );
        let spoken = format!("Browser protection ready: {summary}.");
        (
            "security-low-symbolic",
            summary,
            spoken,
            gtk::AccessibleAnnouncementPriority::Medium,
            false,
        )
    };

    BrowserStatusSummary {
        icon,
        summary,
        spoken,
        priority,
        alert,
    }
}

pub(crate) fn browser_protection_display(
    bp: &BrowserPolicyStatus,
    caps: &Capabilities,
) -> BrowserProtectionDisplay {
    let rows = browser_rows(bp);
    let warnings = browser_warnings(bp);
    let state_key = browser_state_key(bp, caps);
    let status = browser_status_summary(bp, caps);
    BrowserProtectionDisplay {
        icon: status.icon,
        summary: status.summary,
        rows,
        warnings,
        state_key,
        spoken: status.spoken,
        priority: status.priority,
        alert: status.alert,
    }
}

/// Whether a visible Settings refusal error should be cleared on a fresh
/// daemon status update.
pub(super) fn should_clear_settings_error(
    status: &Status,
    prev_settings: Option<Settings>,
    had_locked: bool,
) -> bool {
    let settings_changed = prev_settings.is_some_and(|prev| prev != status.settings);
    let has_locked = status.blocks.iter().any(|b| b.locked);
    let unlocked = had_locked && !has_locked;
    let has_restriction =
        has_locked || status.frozen_until > status.now || status.blocks.iter().any(|b| b.enforcing);
    settings_changed || unlocked || !has_restriction
}

/// What DeepWork can't stop on this OS.
#[cfg(not(windows))]
pub const LIMITS: &[(&str, &str)] = &[
    (
        "Administrator access",
        "Anyone with sudo can stop the service, except while a hardcore block runs. Locks \
         make giving up harder, not impossible.",
    ),
    (
        "Booting something else",
        "Even hardcore mode can't stop a live USB stick or an edited boot menu. A firmware \
         (BIOS) password and a boot loader password close that gap.",
    ),
    (
        "VPNs, proxies and Tor",
        "Apps that tunnel all traffic elsewhere bypass local blocking. Block those apps if they tempt you.",
    ),
    (
        "Encrypted Client Hello",
        "Some sites hide their name from the filter when the browser uses encrypted DNS. Blocking \
         encrypted DNS prevents most of this.",
    ),
];

/// What DeepWork can't stop on this OS.
#[cfg(windows)]
pub const LIMITS: &[(&str, &str)] = &[
    (
        "Administrator access",
        "Any administrator can stop the service or edit the hosts file. Locks make giving up \
         harder, not impossible. Use a standard account day to day to make it harder still.",
    ),
    (
        "Other browsers",
        "Chrome, Edge, Brave and Firefox block sites through their policies, even behind a VPN \
         extension. Other browsers rely on the hosts file, which VPNs and proxies get around.",
    ),
    (
        "VPN and proxy apps",
        "Apps that tunnel all traffic elsewhere bypass the hosts file. Block those websites too.",
    ),
];

/// Whether the "Website blocking" firewall section should be shown.
///
/// On Linux it stays visible even without firewall capabilities so the page
/// can explain what's missing (e.g. system firewall support). On other OSes it
/// is shown only when firewall-backed capabilities are actually available.
pub(super) fn website_blocking_visible(caps: &Capabilities) -> bool {
    caps.os == "Linux" || caps.encrypted_dns || caps.https_filter
}

/// Capability-aware copy and sensitivity for the "Activity and focus tracking"
/// Settings section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActivitySettingsDisplay {
    pub(super) idle_subtitle: &'static str,
    pub(super) idle_sensitive: bool,
    pub(super) foreground_subtitle: &'static str,
    pub(super) foreground_sensitive: bool,
}

pub(super) fn activity_settings_display(caps: &Capabilities) -> ActivitySettingsDisplay {
    let idle_subtitle = if caps.idle_detection {
        "Pause focus stats and usage limits after this many minutes without input \
         (0 disables idle pause; locking the screen still pauses)."
    } else {
        "Idle and screen-lock detection is not available on this system."
    };
    let foreground_subtitle = if caps.foreground_metering {
        "Count app usage only while the app's window is active. \
         Minimized or tray apps pause automatically."
    } else {
        "Active-window tracking is not available in this desktop session. \
         DeepWork counts any running app instead."
    };
    ActivitySettingsDisplay {
        idle_subtitle,
        idle_sensitive: caps.idle_detection,
        foreground_subtitle,
        foreground_sensitive: caps.foreground_metering,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtensionStatusDisplay {
    pub(crate) icon: &'static str,
    pub(crate) subtitle: String,
    pub(crate) action_label: &'static str,
    pub(crate) action_suggested: bool,
    pub(crate) action_a11y: &'static str,
}

pub(crate) fn extension_status_display(ext: &ExtensionStatus) -> ExtensionStatusDisplay {
    if ext.connected {
        let browsers = if ext.browsers.is_empty() {
            "browser".to_string()
        } else {
            ext.browsers.join(", ")
        };
        let version_suffix = ext
            .version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| format!(" (v{v})"))
            .unwrap_or_default();
        ExtensionStatusDisplay {
            icon: "security-high-symbolic",
            subtitle: format!(
                "Connected ({browsers}){version_suffix} · Blocked websites show your block page"
            ),
            action_label: "Troubleshoot",
            action_suggested: false,
            action_a11y: "Troubleshoot browser extension",
        }
    } else {
        ExtensionStatusDisplay {
            icon: "security-low-symbolic",
            subtitle: "Not connected · With the optional DeepWork extension, blocked websites \
                       show your block page instead of a browser error"
                .to_string(),
            action_label: "Set up",
            action_suggested: true,
            action_a11y: "Set up browser extension",
        }
    }
}
