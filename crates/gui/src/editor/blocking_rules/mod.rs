//! Website, import, application, and window title controls for the block editor.

use deepwork_core::protocol::Capabilities;

mod apps;
mod import;
mod url_patterns;
mod websites;
mod window_titles;

#[cfg(test)]
mod tests;

#[cfg(test)]
use apps::{LINUX_ALLOW_TOGGLE_FALLBACK_ERROR, apps_group_description};
pub(super) use apps::{build_app_group, commit_pending_app, render_apps};
#[cfg(test)]
pub(crate) use import::format_import_summary;
#[cfg(test)]
use import::{
    IgnoredExceptionsReason, ImportFeedback, format_import_feedback,
    format_import_summary_with_exceptions, import_file_async,
};
pub(super) use url_patterns::{
    build_url_pattern_group, commit_pending_url_pattern, commit_pending_url_pattern_exception,
};
pub(crate) use websites::PAGE_SIZE;
#[cfg(test)]
use websites::{
    allow_only_subtitle, filter_and_paginate, format_count, format_domain_search_announcement,
    format_group_title, format_show_more_announcement, format_show_more_label,
    website_group_description, website_group_description_for_rules,
};
pub(super) use websites::{
    build_website_group, commit_pending_exception, commit_pending_site,
    update_exceptions_visibility,
};
pub(super) use window_titles::{build_window_title_group, commit_pending_window_title};
#[cfg(test)]
use window_titles::{should_show_window_titles, window_title_group_description};

#[cfg(test)]
use crate::util::ReadImportError;

fn platform_label(caps: &Capabilities) -> &str {
    if caps.os.is_empty() {
        "this system"
    } else {
        caps.os.as_str()
    }
}
