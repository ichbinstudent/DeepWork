//! Version mismatch, state recovery, and browser policy banners displayed above the main window content.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{
    BrowserPolicyStatus, StateRecoveryOutcome, StateRecoveryStatus, Status,
};

use super::ctx::Ctx;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VersionMismatchBanner {
    pub(super) title: String,
    pub(super) show_quit_button: bool,
}

pub(super) fn version_mismatch_banner(
    app_version: &str,
    service_version: &str,
) -> Option<VersionMismatchBanner> {
    if service_version.is_empty() || service_version == app_version {
        return None;
    }
    match deepwork_core::compare_versions(app_version, service_version) {
        Some(std::cmp::Ordering::Equal) => None,
        Some(std::cmp::Ordering::Less) => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Quit and reopen the app after updating."
            ),
            show_quit_button: true,
        }),
        Some(std::cmp::Ordering::Greater) => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Update or restart the DeepWork service."
            ),
            show_quit_button: false,
        }),
        None => Some(VersionMismatchBanner {
            title: format!(
                "This app is version {app_version}, the DeepWork service is {service_version}. \
                 Restart or update both the app and the service so their versions match."
            ),
            show_quit_button: false,
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StateRecoveryBanner {
    pub(super) title: String,
    pub(super) alert_state: String,
}

pub(super) fn state_recovery_banner(
    recovery: Option<&StateRecoveryStatus>,
) -> Option<StateRecoveryBanner> {
    let recovery = recovery?;
    let mut title = if recovery.reason.trim().is_empty() {
        default_recovery_reason(recovery.outcome).to_string()
    } else {
        recovery.reason.trim().to_string()
    };
    if let Some(path) = recovery
        .corrupt_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        title.push_str(&format!(" Unreadable file saved at {path}."));
    }
    let alert_state = format!(
        "recovery:{:?}:{}:{}",
        recovery.outcome,
        recovery.reason.trim(),
        recovery.corrupt_path.as_deref().unwrap_or("")
    );
    Some(StateRecoveryBanner { title, alert_state })
}

fn default_recovery_reason(outcome: StateRecoveryOutcome) -> &'static str {
    match outcome {
        StateRecoveryOutcome::RestoredFromBackup => {
            "DeepWork restored your previous backup after a state file problem."
        }
        StateRecoveryOutcome::ResetToEmpty => {
            "DeepWork could not load your saved state and started without saved blocks."
        }
        StateRecoveryOutcome::Unknown => "DeepWork recovered from a state file problem on startup.",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BrowserPolicyBanner {
    pub(super) title: String,
    pub(super) alert_state: String,
    pub(super) priority: gtk::AccessibleAnnouncementPriority,
}

pub(super) fn browser_policy_banner(bp: &BrowserPolicyStatus) -> Option<BrowserPolicyBanner> {
    let has_truncation = bp.chromium_blocked_truncated > 0
        || bp.chromium_allowed_truncated > 0
        || bp.firefox_blocked_truncated > 0
        || bp.firefox_allowed_truncated > 0;

    if let Some(err) = bp.error.as_deref() {
        Some(BrowserPolicyBanner {
            title: "Couldn't update browser policies. Open Settings to inspect status or copy \
                    diagnostics."
                .to_string(),
            alert_state: format!("browser_policy:error:{}", err.trim()),
            priority: gtk::AccessibleAnnouncementPriority::High,
        })
    } else if bp.firefox_skipped_non_admin {
        Some(BrowserPolicyBanner {
            title: "Firefox was skipped because its policy folder can be changed by \
                    non-administrators."
                .to_string(),
            alert_state: "browser_policy:firefox_skipped_non_admin".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::High,
        })
    } else if bp.firefox_restart_required {
        Some(BrowserPolicyBanner {
            title: "Restart Firefox to apply the updated website block.".to_string(),
            alert_state: "browser_policy:firefox_restart_required".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::High,
        })
    } else if bp.firefox_restart_to_unblock {
        Some(BrowserPolicyBanner {
            title: "Restart Firefox to open the websites that were blocked.".to_string(),
            alert_state: "browser_policy:firefox_restart_to_unblock".to_string(),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        })
    } else if has_truncation {
        Some(BrowserPolicyBanner {
            title: "Some domains exceed the 1,000-entry browser policy limit.".to_string(),
            alert_state: format!(
                "browser_policy:truncated:{},{},{},{}",
                bp.chromium_blocked_truncated,
                bp.chromium_allowed_truncated,
                bp.firefox_blocked_truncated,
                bp.firefox_allowed_truncated,
            ),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        })
    } else if bp.firefox_exceptions_suppressed > 0 {
        Some(BrowserPolicyBanner {
            title: "Firefox is enforcing stricter blocks for conflicting exceptions.".to_string(),
            alert_state: format!(
                "browser_policy:firefox_exceptions_suppressed:{}",
                bp.firefox_exceptions_suppressed,
            ),
            priority: gtk::AccessibleAnnouncementPriority::Medium,
        })
    } else {
        None
    }
}

#[derive(Clone)]
pub(super) struct ShellBanners {
    pub(super) mismatch: adw::Banner,
    pub(super) recovery: adw::Banner,
    pub(super) browser_policy: adw::Banner,
}

impl ShellBanners {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        // App and service from different versions (e.g. the app was open during
        // an update): it works, but newer features may be missing.
        let mismatch = adw::Banner::builder().build();
        let window = ctx.window.clone();
        mismatch.connect_button_clicked(move |_| {
            if let Some(app) = window.application() {
                app.activate_action("quit", None);
            }
        });

        let recovery = adw::Banner::builder()
            .name("state-recovery-banner")
            .button_label("Dismiss")
            .use_markup(false)
            .build();
        let ctx_dismiss = ctx.clone();
        recovery.connect_button_clicked(move |_| {
            ctx_dismiss.act(|client| client.dismiss_state_recovery(), |_| {});
        });

        let browser_policy = adw::Banner::builder()
            .name("browser-policy-banner")
            .button_label("Open Settings")
            .use_markup(false)
            .build();
        let ctx_settings = ctx.clone();
        browser_policy.connect_button_clicked(move |_| {
            ctx_settings.go_settings_tab("protection");
        });

        Self {
            mismatch,
            recovery,
            browser_policy,
        }
    }

    pub(super) fn update_online(&self, ctx: &Ctx, status: &Status, fallbacks: &[&gtk::Widget]) {
        self.update_version_mismatch(ctx, &status.version, fallbacks);
        self.update_state_recovery(ctx, status.state_recovery.as_ref(), fallbacks);
        self.update_browser_policy(ctx, &status.browser_policies, fallbacks);
    }

    pub(super) fn hide_online_banners(&self, fallbacks: &[&gtk::Widget]) {
        crate::util::set_banner_revealed_with_fallback(&self.recovery, false, fallbacks);
        crate::util::set_banner_revealed_with_fallback(&self.browser_policy, false, fallbacks);
    }

    fn update_version_mismatch(
        &self,
        ctx: &Ctx,
        service_version: &str,
        fallbacks: &[&gtk::Widget],
    ) {
        let banner = version_mismatch_banner(deepwork_core::VERSION, service_version);
        if let Some(banner) = &banner {
            self.mismatch.set_title(&banner.title);
            self.mismatch
                .set_button_label(banner.show_quit_button.then_some("Quit"));
            ctx.announce_alert(
                "mismatch",
                &format!("mismatch:{service_version}"),
                Some(&banner.title),
                gtk::AccessibleAnnouncementPriority::High,
            );
        } else {
            ctx.record_announcement_state("mismatch", "ok");
        }
        crate::util::set_banner_revealed_with_fallback(&self.mismatch, banner.is_some(), fallbacks);
    }

    fn update_state_recovery(
        &self,
        ctx: &Ctx,
        recovery: Option<&StateRecoveryStatus>,
        fallbacks: &[&gtk::Widget],
    ) {
        let banner = state_recovery_banner(recovery);
        if let Some(banner) = &banner {
            self.recovery.set_title(&banner.title);
            ctx.announce_alert(
                "state_recovery",
                &banner.alert_state,
                Some(&banner.title),
                gtk::AccessibleAnnouncementPriority::High,
            );
        } else {
            ctx.record_announcement_state("state_recovery", "ok");
        }
        crate::util::set_banner_revealed_with_fallback(&self.recovery, banner.is_some(), fallbacks);
    }

    fn update_browser_policy(
        &self,
        ctx: &Ctx,
        bp: &BrowserPolicyStatus,
        fallbacks: &[&gtk::Widget],
    ) {
        let banner = browser_policy_banner(bp);
        if let Some(banner) = &banner {
            self.browser_policy.set_title(&banner.title);
            ctx.announce_alert(
                "browser_policy",
                &banner.alert_state,
                Some(&banner.title),
                banner.priority,
            );
        } else {
            ctx.record_announcement_state("browser_policy", "ok");
        }
        crate::util::set_banner_revealed_with_fallback(
            &self.browser_policy,
            banner.is_some(),
            fallbacks,
        );
    }
}
