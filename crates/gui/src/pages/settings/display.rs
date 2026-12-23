//! Pure display models, diagnostics formatting, and OS limits for the Settings page.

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
    } else if settings.block_doh || settings.https_filter {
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
pub(super) struct BrowserRowDisplay {
    pub(super) name: String,
    pub(super) icon: &'static str,
    pub(super) subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserProtectionDisplay {
    pub(super) icon: &'static str,
    pub(super) summary: String,
    pub(super) rows: Vec<BrowserRowDisplay>,
    pub(super) warnings: Vec<(String, String)>,
    pub(super) state_key: String,
    pub(super) spoken: String,
    pub(super) priority: gtk::AccessibleAnnouncementPriority,
    pub(super) alert: bool,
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

fn browser_state_label(state: BrowserEnforcementState) -> &'static str {
    match state {
        BrowserEnforcementState::Idle => "idle",
        BrowserEnforcementState::Enforcing => "enforcing",
        BrowserEnforcementState::RestartRequired => "restart_required",
        BrowserEnforcementState::SkippedNonAdmin => "skipped_non_admin",
        BrowserEnforcementState::Error => "error",
        BrowserEnforcementState::Unknown => "unknown",
    }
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
        "cap={}|err={}|skip={}|restart={}|ff_sup={}|trunc={},{},{},{}|b={}",
        caps.browser_policies,
        bp.error.is_some(),
        bp.firefox_skipped_non_admin,
        bp.firefox_restart_required,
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

pub(super) fn browser_protection_display(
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

fn sanitize_single_line(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() > 240 {
        let prefix: String = trimmed.chars().take(240).collect();
        format!("{prefix}…")
    } else {
        trimmed
    }
}

/// Build a privacy-sanitized diagnostic summary for clipboard export.
///
/// Intentionally omits `status.blocks` so passwords, block names, and
/// user-configured domain lists are never included.
pub(super) fn format_diagnostics(
    status: Option<&Status>,
    caps: &Capabilities,
    app_version: &str,
) -> String {
    let os = if caps.os.is_empty() {
        "unknown"
    } else {
        caps.os.as_str()
    };
    let service_version = status
        .map(|s| s.version.as_str())
        .filter(|v| !v.is_empty())
        .unwrap_or("unavailable");
    let net = status.map(|s| &s.net);
    let bp = status.map(|s| &s.browser_policies);

    let mut lines = vec![
        "DeepWork diagnostics".to_string(),
        format!("OS: {os}"),
        format!("App version: {app_version}"),
        format!("Service version: {service_version}"),
        format!(
            "Capabilities: websites={}, website_allowlist={}, browser_policies={}, \
             chromium_policies={}, firefox_policies={}, apps={}, app_allowlist={}, \
             window_titles={}, encrypted_dns={}, https_filter={}, tunnels={}, freeze={}, \
             restart_lock={}, hardcore={}, idle_detection={}, foreground_metering={}",
            caps.websites,
            caps.website_allowlist,
            caps.browser_policies,
            caps.chromium_policies,
            caps.firefox_policies,
            caps.apps,
            caps.app_allowlist,
            caps.window_titles,
            caps.encrypted_dns,
            caps.https_filter,
            caps.tunnels,
            caps.freeze,
            caps.restart_lock,
            caps.hardcore,
            caps.idle_detection,
            caps.foreground_metering,
        ),
    ];

    if let Some(net) = net {
        let fw_err = net
            .error
            .as_deref()
            .map(sanitize_single_line)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "none".to_string());
        lines.push(format!(
            "Firewall: available={}, doh_blocked={}, filtering={}, tunnels_blocked={}, \
             filtered_connections={}, error={fw_err}",
            net.firewall_available,
            net.doh_blocked,
            net.filtering,
            net.tunnels_blocked,
            net.filtered_connections,
        ));
    } else {
        lines.push("Firewall: unavailable".to_string());
    }

    if let Some(bp) = bp {
        let browsers = if bp.browsers.is_empty() {
            "none".to_string()
        } else {
            bp.browsers
                .iter()
                .map(|b| format!("{} ({})", b.name, browser_state_label(b.state)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let bp_err = bp
            .error
            .as_deref()
            .map(sanitize_single_line)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "none".to_string());
        lines.push(format!("Browser policies: detected=[{browsers}]"));
        lines.push(format!(
            "Browser warnings: firefox_skipped_non_admin={}, firefox_restart_required={}, \
             firefox_exceptions_suppressed={}",
            bp.firefox_skipped_non_admin,
            bp.firefox_restart_required,
            bp.firefox_exceptions_suppressed
        ));
        lines.push(format!(
            "Browser truncations: chromium_blocked={}, chromium_allowed={}, \
             firefox_blocked={}, firefox_allowed={}",
            bp.chromium_blocked_truncated,
            bp.chromium_allowed_truncated,
            bp.firefox_blocked_truncated,
            bp.firefox_allowed_truncated
        ));
        lines.push(format!("Browser policy error: {bp_err}"));
    } else {
        lines.push("Browser policies: unavailable".to_string());
    }

    lines.join("\n")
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

/// Capability-aware copy and sensitivity for the "Activity & usage metering"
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
        "Count daily app usage only while the app's window is in the foreground. \
         Minimized or tray apps pause automatically."
    } else {
        "Foreground-only app filtering requires X11 or Windows. Falling back to \
         counting any running process."
    };
    ActivitySettingsDisplay {
        idle_subtitle,
        idle_sensitive: caps.idle_detection,
        foreground_subtitle,
        foreground_sensitive: caps.foreground_metering,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExtensionStatusDisplay {
    pub(super) icon: &'static str,
    pub(super) subtitle: String,
}

pub(super) fn extension_status_display(ext: &ExtensionStatus) -> ExtensionStatusDisplay {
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
                "Connected ({browsers}){version_suffix} · Showing in-tab block pages and \
                 redirects for HTTPS and HTTP sites"
            ),
        }
    } else {
        ExtensionStatusDisplay {
            icon: "security-low-symbolic",
            subtitle: "Not connected · Install the DeepWork Manifest V3 browser extension for \
                       Chrome, Edge, Brave, or Firefox to show in-tab block pages and redirects \
                       on HTTPS sites"
                .to_string(),
        }
    }
}
