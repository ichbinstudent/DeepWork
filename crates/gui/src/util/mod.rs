//! Small widget helpers.

mod file_io;
mod focus;
mod format;
mod forms;
mod lists;
mod until;
mod widgets;

pub use file_io::{ReadImportError, read_file_bounded_async, write_file_bytes_async};
pub use focus::{
    AsyncFocusGuard, has_focus_within, present_alert_dialog_with_focus, present_dialog_with_focus,
    set_banner_revealed_with_fallback, set_sensitive_with_fallback, set_visible_with_fallback,
};
pub use format::{
    all_apps_but, all_websites_but, badge, glib_escape, idle_block_summary, list_summary,
    live_line, log_and_format_client_error, log_and_format_export_dialog_error,
    log_and_format_file_read_error, log_and_format_file_save_error,
    log_and_format_json_serialize_error, plural, schedule_paused_pill_text, short_duration,
    usage_quota_label,
};
// Preserved as public `crate::util` exports even though current callers go through wrappers.
#[allow(unused_imports)]
pub use format::{block_summary, format_client_error, list_summary_for};
pub use forms::{FormError, FormStatus};
pub use lists::{
    focus_listbox, rebuild_listbox, row_key, set_control_name, set_row_key, signature,
};
pub use until::{MODE_CHOICES, MODE_DURATION, MODE_UNTIL, UntilPicker, UntilPickerConfig};
#[allow(unused_imports)]
pub use widgets::color_rgba_for_theme;
pub use widgets::{
    WrapToggleGroup, WrappingActionRow, action_button_row, color_rgba, decorative_gicon,
    decorative_icon, decorative_image, decorative_lock_icon, dot, icon_button, icon_button_labeled,
    pill, text_button, text_button_labeled,
};

/// Groups of the current user that give root-equivalent access (e.g.
/// `docker`), which hardcore mode can't take away.
pub fn root_equivalent_groups() -> Vec<String> {
    const RISKY: &[&str] = &["docker", "lxd", "incus-admin", "disk"];
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let Some(uid) = read("/proc/self/status").lines().find_map(|l| {
        l.strip_prefix("Uid:")
            .and_then(|v| v.split_whitespace().next().map(str::to_string))
    }) else {
        return vec![];
    };
    let passwd = read("/etc/passwd");
    let Some((name, gid)) = passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 3 && f[2] == uid).then(|| (f[0].to_string(), f[3].to_string()))
    }) else {
        return vec![];
    };
    read("/etc/group")
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() < 4 || !RISKY.contains(&f[0]) {
                return None;
            }
            let member = f[2] == gid || f[3].split(',').any(|m| m == name);
            member.then(|| f[0].to_string())
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;
