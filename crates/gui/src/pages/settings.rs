//! "Settings" page: how deep website blocking goes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{Settings, format_warning_minutes, parse_warning_minutes};
use deepwork_core::protocol::{
    BrowserEnforcementState, BrowserPolicyStatus, Capabilities, NetStatus, Status,
};

use crate::backup;
use crate::util::{
    AsyncFocusGuard, FormError, decorative_icon, decorative_image, has_focus_within,
    log_and_format_client_error, plural, rebuild_listbox, set_row_key,
};
use crate::window::Ctx;

#[derive(Debug, Clone, PartialEq, Eq)]
struct FirewallStatusDisplay {
    icon: &'static str,
    text: String,
    state_key: String,
    spoken: String,
    priority: gtk::AccessibleAnnouncementPriority,
    alert: bool,
}

fn firewall_status_display(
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
struct BrowserRowDisplay {
    name: String,
    icon: &'static str,
    subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BrowserProtectionDisplay {
    icon: &'static str,
    summary: String,
    rows: Vec<BrowserRowDisplay>,
    warnings: Vec<(String, String)>,
    state_key: String,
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

fn browser_protection_display(
    bp: &BrowserPolicyStatus,
    caps: &Capabilities,
) -> BrowserProtectionDisplay {
    let rows: Vec<BrowserRowDisplay> = bp
        .browsers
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
        .collect();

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

    let browser_sig: Vec<String> = bp
        .browsers
        .iter()
        .map(|b| format!("{}:{}", b.name, browser_state_label(b.state)))
        .collect();
    let state_key = format!(
        "cap={}|err={}|skip={}|restart={}|trunc={},{},{},{}|b={}",
        caps.browser_policies,
        bp.error.is_some(),
        bp.firefox_skipped_non_admin,
        bp.firefox_restart_required,
        bp.chromium_blocked_truncated,
        bp.chromium_allowed_truncated,
        bp.firefox_blocked_truncated,
        bp.firefox_allowed_truncated,
        browser_sig.join(",")
    );

    if !caps.browser_policies {
        let summary = if caps.os.is_empty() {
            "Not available on this system".to_string()
        } else {
            format!("Not available on {} yet", caps.os)
        };
        return BrowserProtectionDisplay {
            icon: "dialog-warning-symbolic",
            spoken: format!("Browser protection: {summary}."),
            summary,
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        };
    }

    let has_truncation = bp.chromium_blocked_truncated > 0
        || bp.chromium_allowed_truncated > 0
        || bp.firefox_blocked_truncated > 0
        || bp.firefox_allowed_truncated > 0;

    if bp.error.is_some() {
        let summary =
            "Couldn't update browser policies. Copy diagnostics or restart the DeepWork service."
                .to_string();
        BrowserProtectionDisplay {
            icon: "dialog-warning-symbolic",
            spoken: format!("Browser protection error: {summary}"),
            summary,
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::High,
            alert: true,
        }
    } else if bp.firefox_skipped_non_admin {
        let summary =
            "Firefox was skipped because its policy folder can be changed by non-administrators"
                .to_string();
        BrowserProtectionDisplay {
            icon: "dialog-warning-symbolic",
            spoken: format!("Browser protection warning: {summary}."),
            summary,
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::High,
            alert: true,
        }
    } else if bp.firefox_restart_required {
        let summary = "Restart Firefox to apply the updated website block".to_string();
        BrowserProtectionDisplay {
            icon: "dialog-warning-symbolic",
            spoken: format!("Browser protection notice: {summary}."),
            summary,
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::High,
            alert: true,
        }
    } else if has_truncation {
        let summary = "Some domains exceed the 1,000-entry browser policy limit".to_string();
        BrowserProtectionDisplay {
            icon: "dialog-warning-symbolic",
            spoken: format!("Browser protection warning: {summary}."),
            summary,
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else if bp.browsers.is_empty() {
        BrowserProtectionDisplay {
            icon: "security-low-symbolic",
            summary: "No supported browsers detected".to_string(),
            spoken: "Browser protection: no supported browsers detected.".to_string(),
            rows,
            warnings,
            state_key,
            priority: gtk::AccessibleAnnouncementPriority::Medium,
            alert: false,
        }
    } else {
        let enforcing_count = bp
            .browsers
            .iter()
            .filter(|b| b.state == BrowserEnforcementState::Enforcing)
            .count();
        if enforcing_count > 0 {
            let summary = format!(
                "Protecting {}",
                plural(enforcing_count, "browser", "browsers")
            );
            BrowserProtectionDisplay {
                icon: "security-high-symbolic",
                spoken: format!("Browser protection active: {summary}."),
                summary,
                rows,
                warnings,
                state_key,
                priority: gtk::AccessibleAnnouncementPriority::Medium,
                alert: false,
            }
        } else {
            let summary = format!(
                "Ready · {} detected",
                plural(bp.browsers.len(), "browser", "browsers")
            );
            BrowserProtectionDisplay {
                icon: "security-low-symbolic",
                spoken: format!("Browser protection ready: {summary}."),
                summary,
                rows,
                warnings,
                state_key,
                priority: gtk::AccessibleAnnouncementPriority::Medium,
                alert: false,
            }
        }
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
fn format_diagnostics(status: Option<&Status>, caps: &Capabilities, app_version: &str) -> String {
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
             restart_lock={}, hardcore={}",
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
            "Browser warnings: firefox_skipped_non_admin={}, firefox_restart_required={}",
            bp.firefox_skipped_non_admin, bp.firefox_restart_required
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
fn should_clear_settings_error(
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
fn website_blocking_visible(caps: &Capabilities) -> bool {
    caps.os == "Linux" || caps.encrypted_dns || caps.https_filter
}

/// Build the "What can still get through" preferences group for the current OS.
pub fn limits_group(title: Option<&str>) -> adw::PreferencesGroup {
    let limits = adw::PreferencesGroup::new();
    if let Some(title) = title {
        limits.set_title(title);
    }
    for &(title, text) in LIMITS {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(text)
            .build();
        limits.add(&row);
    }
    limits
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    let group = adw::PreferencesGroup::builder()
        .title("Website blocking")
        .description(
            "Extra protection that kicks in while a block with websites is running. \
             Nothing changes while no websites are blocked.",
        )
        .build();
    let doh = adw::SwitchRow::builder()
        .title("Block encrypted DNS")
        .subtitle(
            "Stops browsers and apps from using DNS over HTTPS or TLS servers (Cloudflare, Google, \
             Quad9, NextDNS…) to look up blocked sites. Recommended.",
        )
        .build();
    let filter = adw::SwitchRow::builder()
        .title("Filter all web traffic")
        .subtitle(
            "Checks the site name of every web connection, so blocks also work in Flatpak \
             browsers, with custom DNS or direct IP addresses. Nothing is decrypted. Connections \
             that don't name their site are refused, and HTTP/3 is turned off while filtering, \
             so browsers use regular HTTPS.",
        )
        .build();
    let status = adw::ActionRow::builder().title("Status").build();
    status.add_css_class("property");
    let status_icon = decorative_image();
    status.add_prefix(&status_icon);
    let settings_error = FormError::unbound();
    group.add(&doh);
    group.add(&filter);
    group.add(&status);
    group.add(settings_error.widget());
    content.append(&group);

    let browser_group = adw::PreferencesGroup::builder()
        .title("Browser protection")
        .description(
            "Enterprise policies enforce website blocks inside supported browsers and disable \
             DNS-over-HTTPS while a block runs.",
        )
        .build();
    let browser_status_row = adw::ActionRow::builder().title("Status").build();
    browser_status_row.add_css_class("property");
    let browser_status_icon = decorative_image();
    browser_status_row.add_prefix(&browser_status_icon);
    browser_group.add(&browser_status_row);
    let browser_list = gtk::ListBox::new();
    browser_list.add_css_class("boxed-list");
    browser_list.set_selection_mode(gtk::SelectionMode::None);
    browser_list.set_margin_top(12);
    browser_list.set_visible(false);
    browser_group.add(&browser_list);
    let browser_warnings = gtk::ListBox::new();
    browser_warnings.add_css_class("boxed-list");
    browser_warnings.set_selection_mode(gtk::SelectionMode::None);
    browser_warnings.set_margin_top(12);
    browser_warnings.set_visible(false);
    browser_group.add(&browser_warnings);
    content.append(&browser_group);

    let notifications = adw::PreferencesGroup::builder()
        .title("Notifications")
        .description(
            "Desktop warnings before a scheduled block starts or a break ends. \
             Enter comma-separated minutes (for example, 5, 1), or leave empty to turn off.",
        )
        .build();
    let warning_row = adw::EntryRow::builder()
        .title("Warn before blocking (minutes)")
        .show_apply_button(true)
        .build();
    let warning_error = FormError::new(&warning_row);
    warning_error.clear_on_changed(&warning_row);
    notifications.add(&warning_row);
    notifications.add(warning_error.widget());
    content.append(&notifications);

    // Only shown while a hardcore block runs.
    let hardcore = adw::PreferencesGroup::builder()
        .title("Hardcore mode")
        .build();
    let hc_row = adw::ActionRow::builder()
        .title("Administrator rights are off")
        .build();
    hc_row.add_prefix(&decorative_icon("changes-prevent-symbolic"));
    hardcore.add(&hc_row);
    let hc_warnings = gtk::ListBox::new();
    hc_warnings.add_css_class("boxed-list");
    hc_warnings.set_selection_mode(gtk::SelectionMode::None);
    hc_warnings.set_margin_top(12);
    hardcore.add(&hc_warnings);
    content.append(&hardcore);

    let backup_group = adw::PreferencesGroup::builder()
        .title("Backup and transfer")
        .description(
            "Export your blocks, schedules, settings, and statistics to a JSON file, or restore \
             from a backup on another device.",
        )
        .build();
    let include_stats = adw::SwitchRow::builder()
        .title("Include statistics")
        .subtitle("Also include daily focus and blocked-app history when exporting")
        .active(true)
        .build();
    let export_row = adw::ActionRow::builder()
        .title("Export configuration")
        .subtitle("Save blocks, schedules, and settings to a JSON file")
        .activatable(true)
        .build();
    let export_btn = gtk::Button::builder()
        .label("Export…")
        .valign(gtk::Align::Center)
        .build();
    export_row.add_suffix(&export_btn);
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_btn.connect_clicked(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_row.connect_activated(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    let import_row = adw::ActionRow::builder()
        .title("Import configuration")
        .subtitle("Merge or replace blocks and settings from a JSON backup")
        .activatable(true)
        .build();
    let import_btn = gtk::Button::builder()
        .label("Import…")
        .valign(gtk::Align::Center)
        .build();
    import_row.add_suffix(&import_btn);
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
    }
    {
        let ctx = ctx.clone();
        import_row.connect_activated(move |_| backup::import_dialog(&ctx));
    }
    backup_group.add(&include_stats);
    backup_group.add(&export_row);
    backup_group.add(&import_row);
    content.append(&backup_group);

    let limits = limits_group(Some("What can still get through"));
    content.append(&limits);

    let help = adw::PreferencesGroup::builder().title("Help").build();
    let copy_diag_row = adw::ActionRow::builder()
        .title("Copy diagnostics")
        .subtitle("Copy sanitized system, firewall, and browser protection status for bug reports")
        .activatable(true)
        .build();
    let copy_diag_btn = gtk::Button::builder()
        .label("Copy")
        .valign(gtk::Align::Center)
        .build();
    copy_diag_row.add_suffix(&copy_diag_btn);
    {
        let ctx = ctx.clone();
        let copy_action = Rc::new(move || {
            let status = ctx.store.status();
            let caps = ctx.store.capabilities();
            let report = format_diagnostics(status.as_deref(), &caps, deepwork_core::VERSION);
            gtk::prelude::WidgetExt::display(&ctx.window)
                .clipboard()
                .set_text(&report);
            ctx.toast("Diagnostics copied to clipboard");
            ctx.announce(
                "Diagnostics copied to clipboard.",
                gtk::AccessibleAnnouncementPriority::Medium,
            );
        });
        let on_btn = copy_action.clone();
        copy_diag_btn.connect_clicked(move |_| on_btn());
        copy_diag_row.connect_activated(move |_| copy_action());
    }
    help.add(&copy_diag_row);
    let troubleshooting = adw::ActionRow::builder()
        .title("Troubleshooting guide")
        .subtitle("Service status, access errors, and blocking checks")
        .activatable(true)
        .build();
    troubleshooting.add_suffix(&decorative_icon("adw-external-link-symbolic"));
    {
        let window = ctx.window.clone();
        troubleshooting.connect_activated(move |_| {
            gtk::UriLauncher::new(crate::TROUBLESHOOTING_URL).launch(
                Some(&window),
                gtk::gio::Cancellable::NONE,
                |_| {},
            );
        });
    }
    help.add(&troubleshooting);
    content.append(&help);

    // Programmatic updates must not be sent back to the daemon.
    let syncing = Rc::new(Cell::new(false));
    let in_flight = Rc::new(Cell::new(false));
    let send = {
        let (ctx, doh, filter, syncing, in_flight, settings_error) = (
            ctx.clone(),
            doh.clone(),
            filter.clone(),
            syncing.clone(),
            in_flight.clone(),
            settings_error.clone(),
        );
        move |target: &adw::SwitchRow| {
            if syncing.get() || in_flight.get() {
                return;
            }
            let focus_guard = AsyncFocusGuard::capture(target);
            settings_error.clear();
            in_flight.set(true);
            doh.set_sensitive(false);
            filter.set_sensitive(false);
            let current = ctx
                .store
                .status()
                .map(|s| s.settings.clone())
                .unwrap_or_default();
            let settings = Settings {
                block_doh: doh.is_active(),
                https_filter: filter.is_active(),
                warning_minutes: current.warning_minutes,
            };
            let (ctx2, doh, filter, syncing, in_flight, settings_error, target) = (
                ctx.clone(),
                doh.clone(),
                filter.clone(),
                syncing.clone(),
                in_flight.clone(),
                settings_error.clone(),
                target.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.set_settings(settings),
                move |res| {
                    in_flight.set(false);
                    let caps = ctx2.store.capabilities();
                    doh.set_sensitive(caps.encrypted_dns);
                    filter.set_sensitive(caps.https_filter);
                    // Sync with the real daemon state (rolls back on refusal).
                    if let Some(s) = ctx2.store.status() {
                        syncing.set(true);
                        doh.set_active(s.settings.block_doh);
                        filter.set_active(s.settings.https_filter);
                        syncing.set(false);
                    }
                    if let Err(e) = res {
                        settings_error.set_for(&target, &log_and_format_client_error(&e));
                    }
                    focus_guard.restore();
                },
            );
        }
    };
    {
        let send = send.clone();
        doh.connect_active_notify(move |row| send(row));
    }
    filter.connect_active_notify(move |row| send(row));

    let last_synced_warnings: Rc<RefCell<Option<Vec<u32>>>> = Rc::new(RefCell::new(None));
    let warning_in_flight = Rc::new(Cell::new(false));
    {
        let (ctx, warning_row, warning_error, warning_in_flight, last_synced_warnings) = (
            ctx.clone(),
            warning_row.clone(),
            warning_error.clone(),
            warning_in_flight.clone(),
            last_synced_warnings.clone(),
        );
        warning_row.connect_apply(move |row| {
            if warning_in_flight.get() {
                return;
            }
            warning_error.clear();
            let parsed = match parse_warning_minutes(&row.text()) {
                Ok(v) => v,
                Err(e) => {
                    warning_error.set(&e.0);
                    return;
                }
            };
            let current = ctx
                .store
                .status()
                .map(|s| s.settings.clone())
                .unwrap_or_default();
            let settings = Settings {
                block_doh: current.block_doh,
                https_filter: current.https_filter,
                warning_minutes: parsed,
            };
            let focus_guard = AsyncFocusGuard::capture(row);
            warning_in_flight.set(true);
            row.set_sensitive(false);
            let (ctx2, row, warning_error, warning_in_flight, last_synced_warnings) = (
                ctx.clone(),
                row.clone(),
                warning_error.clone(),
                warning_in_flight.clone(),
                last_synced_warnings.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.set_settings(settings),
                move |res| {
                    warning_in_flight.set(false);
                    row.set_sensitive(true);
                    if let Some(s) = ctx2.store.status() {
                        let formatted = format_warning_minutes(&s.settings.warning_minutes);
                        if row.text().as_str() != formatted {
                            row.set_text(&formatted);
                        }
                        *last_synced_warnings.borrow_mut() =
                            Some(s.settings.warning_minutes.clone());
                    }
                    if let Err(e) = res {
                        warning_error.set(&log_and_format_client_error(&e));
                    }
                    focus_guard.restore();
                },
            );
        });
    }

    let prev_warnings: RefCell<Option<Vec<String>>> = RefCell::new(None);
    let prev_browser_rows: RefCell<Option<Vec<BrowserRowDisplay>>> = RefCell::new(None);
    let prev_browser_warnings: RefCell<Option<Vec<(String, String)>>> = RefCell::new(None);
    let prev_browser_error: RefCell<Option<String>> = RefCell::new(None);
    let prev_settings: Cell<Option<Settings>> = Cell::new(None);
    let prev_locked: Cell<bool> = Cell::new(false);
    let prev_net_error: RefCell<Option<String>> = RefCell::new(None);
    let update = {
        let ctx = ctx.clone();
        let group = group.clone();
        let browser_status_row = browser_status_row.clone();
        let browser_status_icon = browser_status_icon.clone();
        let browser_list = browser_list.clone();
        let browser_warnings = browser_warnings.clone();
        let settings_error = settings_error.clone();
        let warning_row = warning_row.clone();
        let warning_in_flight = warning_in_flight.clone();
        let last_synced_warnings = last_synced_warnings.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let caps = ctx.store.capabilities();
            if !in_flight.get() {
                syncing.set(true);
                doh.set_active(s.settings.block_doh);
                filter.set_active(s.settings.https_filter);
                syncing.set(false);
                doh.set_sensitive(caps.encrypted_dns);
                filter.set_sensitive(caps.https_filter);
            }
            if !warning_in_flight.get() {
                let changed = last_synced_warnings.borrow().as_deref()
                    != Some(s.settings.warning_minutes.as_slice());
                if changed
                    && (last_synced_warnings.borrow().is_none() || !has_focus_within(&warning_row))
                {
                    let formatted = format_warning_minutes(&s.settings.warning_minutes);
                    if warning_row.text().as_str() != formatted {
                        warning_row.set_text(&formatted);
                    }
                    *last_synced_warnings.borrow_mut() = Some(s.settings.warning_minutes.clone());
                }
                warning_row.set_sensitive(true);
            }
            let last_settings = prev_settings.replace(Some(s.settings.clone()));
            let had_locked = prev_locked.replace(s.blocks.iter().any(|b| b.locked));
            if settings_error.widget().is_visible()
                && should_clear_settings_error(&s, last_settings, had_locked)
            {
                settings_error.clear();
            }
            let net = &s.net;
            if *prev_net_error.borrow() != net.error {
                if let Some(err) = &net.error {
                    eprintln!("deepwork: firewall error: {err}");
                }
                *prev_net_error.borrow_mut() = net.error.clone();
            }
            // Nothing to switch on this OS: leave the section out. (On Linux
            // it stays, to explain what's missing, e.g. system firewall support.)
            let show_website_blocking = website_blocking_visible(&caps);
            group.set_visible(show_website_blocking);
            if show_website_blocking {
                let fw = firewall_status_display(net, &s.settings, &caps.os);
                status_icon.set_icon_name(Some(fw.icon));
                status.set_subtitle(&fw.text);
                if fw.alert {
                    ctx.announce_alert("firewall", &fw.state_key, Some(&fw.spoken), fw.priority);
                } else {
                    ctx.announce_change("firewall", &fw.state_key, Some(&fw.spoken), fw.priority);
                }
            } else {
                ctx.clear_announcement_state("firewall");
            }

            let bp = &s.browser_policies;
            if *prev_browser_error.borrow() != bp.error {
                if let Some(err) = &bp.error {
                    eprintln!("deepwork: browser policy error: {err}");
                }
                *prev_browser_error.borrow_mut() = bp.error.clone();
            }
            let bp_disp = browser_protection_display(bp, &caps);
            browser_status_icon.set_icon_name(Some(bp_disp.icon));
            browser_status_row.set_subtitle(&gtk::glib::markup_escape_text(&bp_disp.summary));
            if prev_browser_rows.borrow().as_deref() != Some(bp_disp.rows.as_slice()) {
                *prev_browser_rows.borrow_mut() = Some(bp_disp.rows.clone());
                rebuild_listbox(&browser_list, &[browser_status_row.upcast_ref()], |list| {
                    list.set_visible(!bp_disp.rows.is_empty());
                    for item in &bp_disp.rows {
                        let row = adw::ActionRow::builder()
                            .title(gtk::glib::markup_escape_text(&item.name).as_str())
                            .subtitle(gtk::glib::markup_escape_text(&item.subtitle).as_str())
                            .build();
                        set_row_key(&row, &item.name);
                        row.add_prefix(&decorative_icon(item.icon));
                        list.append(&row);
                    }
                });
            }
            if prev_browser_warnings.borrow().as_deref() != Some(bp_disp.warnings.as_slice()) {
                *prev_browser_warnings.borrow_mut() = Some(bp_disp.warnings.clone());
                rebuild_listbox(
                    &browser_warnings,
                    &[browser_status_row.upcast_ref()],
                    |list| {
                        list.set_visible(!bp_disp.warnings.is_empty());
                        for (title, detail) in &bp_disp.warnings {
                            let row = adw::ActionRow::builder()
                                .title(gtk::glib::markup_escape_text(title).as_str())
                                .subtitle(gtk::glib::markup_escape_text(detail).as_str())
                                .build();
                            set_row_key(&row, title);
                            row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                            list.append(&row);
                        }
                    },
                );
            }
            if bp_disp.alert {
                ctx.announce_alert(
                    "browser_protection",
                    &bp_disp.state_key,
                    Some(&bp_disp.spoken),
                    bp_disp.priority,
                );
            } else {
                ctx.announce_change(
                    "browser_protection",
                    &bp_disp.state_key,
                    Some(&bp_disp.spoken),
                    bp_disp.priority,
                );
            }

            let hc = &s.hardcore;
            let hc_active = hc.until > s.now;
            hardcore.set_visible(hc_active);
            let hc_until = deepwork_core::format_time(hc.until);
            let hc_subtitle = format!(
                "Nobody can use sudo, su, pkexec or admin passwords until {hc_until}{}.",
                if net.tunnels_blocked {
                    ". VPN tunnels are refused"
                } else {
                    ""
                }
            );
            hc_row.set_subtitle(&hc_subtitle);
            if hc_active {
                ctx.announce_change(
                    "hardcore_state",
                    &format!("active:{hc_until}:{}", net.tunnels_blocked),
                    Some(&format!("Hardcore mode active. {hc_subtitle}")),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            } else {
                ctx.announce_change(
                    "hardcore_state",
                    "inactive",
                    Some("Hardcore mode ended."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            if prev_warnings.borrow().as_deref() != Some(hc.warnings.as_slice()) {
                *prev_warnings.borrow_mut() = Some(hc.warnings.clone());
                rebuild_listbox(
                    &hc_warnings,
                    &[hc_row.upcast_ref(), doh.upcast_ref()],
                    |list| {
                        list.set_visible(!hc.warnings.is_empty());
                        for w in &hc.warnings {
                            let row = adw::ActionRow::builder()
                                .title("Still open")
                                .subtitle(gtk::glib::markup_escape_text(w).as_str())
                                .build();
                            set_row_key(&row, w);
                            row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
                            list.append(&row);
                        }
                    },
                );
            }
            if hc_active && !hc.warnings.is_empty() {
                let state = hc.warnings.join("\n");
                let msg = format!("Warning: still open: {}", hc.warnings.join(". "));
                ctx.announce_alert(
                    "hardcore_warnings",
                    &state,
                    Some(&msg),
                    gtk::AccessibleAnnouncementPriority::High,
                );
            } else {
                ctx.record_announcement_state("hardcore_warnings", "");
            }
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    crate::pages::page_shell(&content, &header).upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deepwork_core::protocol::BlockStatus;

    fn net_available() -> NetStatus {
        NetStatus {
            firewall_available: true,
            ..Default::default()
        }
    }

    fn status_with(settings: Settings, locked: bool, enforcing: bool, frozen: bool) -> Status {
        let block = BlockStatus {
            locked,
            enforcing,
            ..Default::default()
        };
        Status {
            now: 100.0,
            frozen_until: if frozen { 200.0 } else { 0.0 },
            settings,
            blocks: vec![block],
            ..Default::default()
        }
    }

    #[test]
    fn firewall_status_shows_off_when_both_switches_disabled() {
        let settings = Settings {
            block_doh: false,
            https_filter: false,
            ..Default::default()
        };
        let fw = firewall_status_display(&net_available(), &settings, "Linux");
        assert_eq!(fw.text, "Off");
        assert_eq!(fw.state_key, "off");
        assert_eq!(fw.spoken, "Website protection is off.");
        assert!(!fw.alert);
    }

    #[test]
    fn firewall_status_shows_waiting_when_any_switch_enabled() {
        for settings in [
            Settings {
                block_doh: true,
                https_filter: false,
                ..Default::default()
            },
            Settings {
                block_doh: false,
                https_filter: true,
                ..Default::default()
            },
            Settings {
                block_doh: true,
                https_filter: true,
                ..Default::default()
            },
        ] {
            let fw = firewall_status_display(&net_available(), &settings, "Linux");
            assert_eq!(fw.text, "Waiting for the next website block");
            assert_eq!(fw.state_key, "waiting");
            assert!(!fw.alert);
        }
    }

    #[test]
    fn firewall_status_hides_nft_and_raw_net_error_jargon() {
        let settings = Settings {
            block_doh: true,
            https_filter: false,
            ..Default::default()
        };
        let unavailable = NetStatus {
            firewall_available: false,
            ..Default::default()
        };
        let fw = firewall_status_display(&unavailable, &settings, "Linux");
        assert!(!fw.text.to_ascii_lowercase().contains("nft"));
        assert!(!fw.spoken.to_ascii_lowercase().contains("nft"));

        let errored = NetStatus {
            firewall_available: true,
            error: Some(
                "nft: Error: Could not process rule: Operation not permitted\nline 2".into(),
            ),
            ..Default::default()
        };
        let fw = firewall_status_display(&errored, &settings, "Linux");
        assert!(!fw.text.to_ascii_lowercase().contains("nft"));
        assert!(!fw.text.contains("Operation not permitted"));
        assert!(!fw.spoken.to_ascii_lowercase().contains("nft"));
        assert!(fw.alert);
    }

    #[test]
    fn settings_error_clears_on_unlock_freeze_end_or_settings_change() {
        let s_on = Settings {
            block_doh: true,
            https_filter: false,
            ..Default::default()
        };
        let s_off = Settings {
            block_doh: false,
            https_filter: false,
            ..Default::default()
        };

        // Remains visible while a locked block is still active and settings haven't changed.
        assert!(!should_clear_settings_error(
            &status_with(s_on.clone(), true, true, false),
            Some(s_on.clone()),
            true,
        ));

        // Clears once the locked block unlocks (even if still enforcing).
        assert!(should_clear_settings_error(
            &status_with(s_on.clone(), false, true, false),
            Some(s_on.clone()),
            true,
        ));

        // Remains visible while a freeze is active.
        assert!(!should_clear_settings_error(
            &status_with(s_on.clone(), false, false, true),
            Some(s_on.clone()),
            false,
        ));

        // Clears once the freeze ends and no block is locked/enforcing.
        assert!(should_clear_settings_error(
            &status_with(s_on.clone(), false, false, false),
            Some(s_on.clone()),
            false,
        ));

        // Clears immediately when daemon settings change externally.
        assert!(should_clear_settings_error(
            &status_with(s_off, true, true, false),
            Some(s_on),
            true,
        ));
    }

    #[test]
    fn website_blocking_section_hidden_on_non_linux_without_firewall_capabilities() {
        for os in ["Windows", "macOS"] {
            let caps = Capabilities {
                os: os.into(),
                websites: true,
                browser_policies: true,
                encrypted_dns: false,
                https_filter: false,
                hardcore: false,
                ..Default::default()
            };
            assert!(!website_blocking_visible(&caps));

            let mut with_doh = caps.clone();
            with_doh.encrypted_dns = true;
            assert!(website_blocking_visible(&with_doh));

            let mut with_https = caps;
            with_https.https_filter = true;
            assert!(website_blocking_visible(&with_https));
        }

        let linux_without_fw = Capabilities {
            os: "Linux".into(),
            encrypted_dns: false,
            https_filter: false,
            ..Default::default()
        };
        assert!(website_blocking_visible(&linux_without_fw));
    }

    #[test]
    fn browser_protection_display_formats_states_and_hides_raw_error_jargon() {
        use deepwork_core::protocol::BrowserEntry;

        let caps = Capabilities::all("Linux");

        // Enforcing browsers without warnings.
        let enforcing = BrowserPolicyStatus {
            browsers: vec![
                BrowserEntry {
                    name: "Chrome".into(),
                    state: BrowserEnforcementState::Enforcing,
                },
                BrowserEntry {
                    name: "Brave".into(),
                    state: BrowserEnforcementState::Enforcing,
                },
            ],
            ..Default::default()
        };
        let d = browser_protection_display(&enforcing, &caps);
        assert_eq!(d.summary, "Protecting 2 browsers");
        assert_eq!(d.rows.len(), 2);
        assert!(d.warnings.is_empty());
        assert!(!d.alert);

        // Firefox restart reminder + truncation counts.
        let warn = BrowserPolicyStatus {
            browsers: vec![
                BrowserEntry {
                    name: "Chrome".into(),
                    state: BrowserEnforcementState::Enforcing,
                },
                BrowserEntry {
                    name: "Firefox".into(),
                    state: BrowserEnforcementState::RestartRequired,
                },
            ],
            firefox_restart_required: true,
            chromium_blocked_truncated: 15,
            firefox_blocked_truncated: 15,
            ..Default::default()
        };
        let d = browser_protection_display(&warn, &caps);
        assert!(d.summary.contains("Restart Firefox"));
        assert!(d.alert);
        assert_eq!(d.warnings.len(), 3);
        assert!(d.warnings.iter().any(|(t, _)| t == "Restart Firefox"));
        assert!(
            d.warnings
                .iter()
                .any(|(t, s)| t == "Chromium domain limit reached" && s.contains("15 blocked"))
        );
        assert!(
            d.warnings
                .iter()
                .any(|(t, s)| t == "Firefox domain limit reached" && s.contains("15 blocked"))
        );

        // Truncation-only (e.g. large filter list): shown as warning without
        // firing an urgent startup alert on unrelated pages.
        let truncated_only = BrowserPolicyStatus {
            browsers: vec![BrowserEntry {
                name: "Chrome".into(),
                state: BrowserEnforcementState::Enforcing,
            }],
            chromium_blocked_truncated: 250,
            ..Default::default()
        };
        let d = browser_protection_display(&truncated_only, &caps);
        assert!(d.summary.contains("1,000-entry"));
        assert!(!d.alert);
        assert_eq!(d.warnings.len(), 1);

        // Skipped non-admin Firefox directory.
        let skipped = BrowserPolicyStatus {
            browsers: vec![BrowserEntry {
                name: "Firefox".into(),
                state: BrowserEnforcementState::SkippedNonAdmin,
            }],
            firefox_skipped_non_admin: true,
            ..Default::default()
        };
        let d = browser_protection_display(&skipped, &caps);
        assert!(d.summary.contains("Firefox was skipped"));
        assert!(d.alert);
        assert!(d.warnings.iter().any(|(t, _)| t == "Firefox skipped"));

        // Write error hides raw OS paths and errno jargon in primary status.
        let errored = BrowserPolicyStatus {
            browsers: vec![BrowserEntry {
                name: "Chrome".into(),
                state: BrowserEnforcementState::Error,
            }],
            error: Some(
                "/etc/opt/chrome/policies/managed/deepwork.json: EACCES Permission denied".into(),
            ),
            ..Default::default()
        };
        let d = browser_protection_display(&errored, &caps);
        assert!(!d.summary.contains("EACCES"));
        assert!(!d.summary.contains("/etc/opt/chrome"));
        assert!(!d.spoken.contains("EACCES"));
        assert!(d.alert);
        assert!(d.warnings.iter().any(|(t, _)| t == "Policy update failed"));
    }

    #[test]
    fn diagnostics_report_includes_system_and_browser_status_and_excludes_private_data() {
        use deepwork_core::model::BlockConfig;
        use deepwork_core::protocol::BrowserEntry;

        let caps = Capabilities {
            os: "Windows".into(),
            websites: true,
            browser_policies: true,
            chromium_policies: true,
            firefox_policies: true,
            ..Default::default()
        };
        let status = Status {
            version: "0.3.1".into(),
            blocks: vec![BlockStatus {
                id: "blk-secret".into(),
                config: BlockConfig {
                    name: "My Private Therapy Block".into(),
                    websites: vec!["secret-diary.example".into()],
                    ..Default::default()
                },
                has_password: true,
                active: true,
                enforcing: true,
                ..Default::default()
            }],
            net: NetStatus {
                firewall_available: false,
                ..Default::default()
            },
            browser_policies: BrowserPolicyStatus {
                browsers: vec![
                    BrowserEntry {
                        name: "Chrome".into(),
                        state: BrowserEnforcementState::Enforcing,
                    },
                    BrowserEntry {
                        name: "Firefox".into(),
                        state: BrowserEnforcementState::RestartRequired,
                    },
                ],
                firefox_skipped_non_admin: false,
                firefox_restart_required: true,
                chromium_blocked_truncated: 42,
                chromium_allowed_truncated: 0,
                firefox_blocked_truncated: 42,
                firefox_allowed_truncated: 0,
                error: Some("registry write failed".into()),
            },
            capabilities: caps.clone(),
            ..Default::default()
        };

        let report = format_diagnostics(Some(&status), &caps, "0.3.1");
        assert!(report.contains("OS: Windows"));
        assert!(report.contains("App version: 0.3.1"));
        assert!(report.contains("Service version: 0.3.1"));
        assert!(report.contains("browser_policies=true"));
        assert!(report.contains("Firewall: available=false"));
        assert!(report.contains("Chrome (enforcing)"));
        assert!(report.contains("Firefox (restart_required)"));
        assert!(report.contains("firefox_restart_required=true"));
        assert!(report.contains("chromium_blocked=42"));
        assert!(report.contains("Browser policy error: registry write failed"));

        // Must never leak block names, block IDs, domain lists, or passwords.
        assert!(!report.contains("My Private Therapy Block"));
        assert!(!report.contains("secret-diary.example"));
        assert!(!report.contains("blk-secret"));
        assert!(!report.to_ascii_lowercase().contains("password"));
    }
}
