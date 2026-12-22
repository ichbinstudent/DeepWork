//! Version mismatch and state recovery banners displayed above the main window content.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{StateRecoveryOutcome, StateRecoveryStatus, Status};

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

#[derive(Clone)]
pub(super) struct ShellBanners {
    pub(super) mismatch: adw::Banner,
    pub(super) recovery: adw::Banner,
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

        Self { mismatch, recovery }
    }

    pub(super) fn update_online(&self, ctx: &Ctx, status: &Status, fallbacks: &[&gtk::Widget]) {
        self.update_version_mismatch(ctx, &status.version, fallbacks);
        self.update_state_recovery(ctx, status.state_recovery.as_ref(), fallbacks);
    }

    pub(super) fn hide_recovery(&self, fallbacks: &[&gtk::Widget]) {
        crate::util::set_banner_revealed_with_fallback(&self.recovery, false, fallbacks);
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
}
