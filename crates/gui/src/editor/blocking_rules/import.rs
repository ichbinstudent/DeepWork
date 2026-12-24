//! Asynchronous website list file import for the block editor.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists;
use deepwork_core::model::{MAX_WEBSITES, WebsiteMode};
use gtk::{gio, glib};

use super::url_patterns::render_url_patterns;
use super::websites::{render_exceptions, render_sites};
use crate::editor::Editor;
use crate::editor::draft::BlockDraft;
use crate::util::{AsyncFocusGuard, ReadImportError, plural, read_file_bounded_async};

/// Maximum file size accepted by `Import…` (32 MiB) so accidentally picking
/// a huge binary file cannot exhaust memory.
const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;

pub(super) async fn import_file_async(
    file: gio::File,
    max_bytes: usize,
    cancellable: gio::Cancellable,
) -> Result<lists::ParsedDomainList, ReadImportError> {
    let bytes = read_file_bounded_async(&file, max_bytes, Some(&cancellable)).await?;
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let parsed = lists::parse_website_import_bytes(&bytes);
        let _ = tx.send_blocking(parsed);
    });
    let Ok(parsed) = rx.recv().await else {
        return Err(ReadImportError::Cancelled);
    };
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    Ok(parsed)
}

fn finish_import_guard(ed: &Editor, cancellable: &gio::Cancellable, focus_guard: &AsyncFocusGuard) {
    let mut slot = ed.import_cancellable.borrow_mut();
    if slot.as_ref() == Some(cancellable) {
        *slot = None;
    }
    ed.importing.set(false);
    ed.import_sites
        .set_sensitive(ed.draft.borrow().can_add_sites());
    focus_guard.restore_or_fallback(&[ed.add_site.upcast_ref(), ed.sites_search.upcast_ref()]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnoredExceptionsReason {
    AllowOnlyMode,
    LockedBlock,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ImportFeedback {
    pub(crate) added_sites: usize,
    pub(crate) sites_over_limit: usize,
    pub(crate) added_exceptions: usize,
    pub(crate) exceptions_over_limit: usize,
    pub(crate) added_url_patterns: usize,
    pub(crate) url_patterns_over_limit: usize,
    pub(crate) added_url_pattern_exceptions: usize,
    pub(crate) url_pattern_exceptions_over_limit: usize,
    pub(crate) ignored_exceptions: usize,
    pub(crate) ignored_exceptions_reason: Option<IgnoredExceptionsReason>,
    pub(crate) ignored_window_titles: usize,
    pub(crate) ignored_apps: usize,
    pub(crate) ignored_usage_limits: usize,
    pub(crate) skipped: usize,
}

fn join_english_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

#[cfg(test)]
pub(crate) fn format_import_summary(added: usize, over_limit: usize, skipped: usize) -> String {
    format_import_summary_with_exceptions(added, over_limit, 0, 0, skipped)
}

#[cfg(test)]
pub(crate) fn format_import_summary_with_exceptions(
    added_sites: usize,
    sites_over_limit: usize,
    added_exceptions: usize,
    exceptions_over_limit: usize,
    skipped: usize,
) -> String {
    format_import_feedback(ImportFeedback {
        added_sites,
        sites_over_limit,
        added_exceptions,
        exceptions_over_limit,
        skipped,
        ..ImportFeedback::default()
    })
}

fn format_non_website_note(feedback: ImportFeedback) -> Option<String> {
    let mut non_website = Vec::new();
    if feedback.ignored_window_titles > 0 {
        non_website.push(plural(
            feedback.ignored_window_titles,
            "window title",
            "window titles",
        ));
    }
    if feedback.ignored_apps > 0 {
        non_website.push(plural(feedback.ignored_apps, "app", "apps"));
    }
    if feedback.ignored_usage_limits > 0 {
        non_website.push(plural(
            feedback.ignored_usage_limits,
            "daily limit",
            "daily limits",
        ));
    }
    (!non_website.is_empty()).then(|| {
        format!(
            " {} can be imported via Settings backup import.",
            join_english_list(&non_website)
        )
    })
}

pub(crate) fn format_import_feedback(feedback: ImportFeedback) -> String {
    let mut imported_parts = Vec::new();
    let total_exceptions = feedback.added_exceptions + feedback.added_url_pattern_exceptions;
    if feedback.added_sites > 0
        || (feedback.added_url_patterns == 0 && total_exceptions == 0)
        || total_exceptions > 0
    {
        imported_parts.push(plural(feedback.added_sites, "website", "websites"));
    }
    if feedback.added_url_patterns > 0 {
        imported_parts.push(plural(
            feedback.added_url_patterns,
            "URL pattern",
            "URL patterns",
        ));
    }
    if total_exceptions > 0 {
        imported_parts.push(plural(total_exceptions, "exception", "exceptions"));
    }
    let mut msg = format!("Imported {}", join_english_list(&imported_parts));
    let over_limit = feedback.sites_over_limit + feedback.exceptions_over_limit;
    if over_limit > 0 {
        msg.push_str(&format!(", {over_limit} over the limit of {MAX_WEBSITES}"));
    }
    let pattern_over_limit =
        feedback.url_patterns_over_limit + feedback.url_pattern_exceptions_over_limit;
    if pattern_over_limit > 0 {
        msg.push_str(&format!(
            ", {pattern_over_limit} URL patterns over the limit of {}",
            deepwork_core::model::MAX_URL_PATTERNS
        ));
    }
    if feedback.ignored_exceptions > 0 {
        let count = plural(feedback.ignored_exceptions, "exception", "exceptions");
        match feedback.ignored_exceptions_reason {
            Some(IgnoredExceptionsReason::AllowOnlyMode) => {
                msg.push_str(&format!(
                    ", ignored {count} (allow-only mode does not use exceptions)"
                ));
            }
            Some(IgnoredExceptionsReason::LockedBlock) => {
                msg.push_str(&format!(
                    ", ignored {count} (cannot add exceptions while locked)"
                ));
            }
            None => {
                msg.push_str(&format!(", ignored {count}"));
            }
        }
    }
    if feedback.skipped > 0 {
        msg.push_str(&format!(
            ", skipped {}",
            plural(feedback.skipped, "line", "lines")
        ));
    }
    if feedback.added_sites > 0 || feedback.added_url_patterns > 0 || total_exceptions > 0 {
        msg.push_str(". Save to apply.");
    } else {
        msg.push('.');
    }
    if let Some(note) = format_non_website_note(feedback) {
        msg.push_str(&note);
    }
    msg
}

fn build_import_file_dialog() -> gtk::FileDialog {
    let lists_filter = gtk::FileFilter::new();
    lists_filter.set_name(Some("Website lists, Cold Turkey (.ctb), and LeechBlock"));
    lists_filter.add_mime_type("text/plain");
    lists_filter.add_mime_type("application/json");
    lists_filter.add_pattern("hosts*");
    lists_filter.add_pattern("*.txt");
    lists_filter.add_pattern("*.list");
    lists_filter.add_pattern("*.ctb");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&lists_filter);
    filters.append(&all);
    gtk::FileDialog::builder()
        .title("Import Websites")
        .modal(true)
        .filters(&filters)
        .build()
}

fn apply_imported_list(draft: &mut BlockDraft, parsed: lists::ParsedDomainList) -> ImportFeedback {
    let (added_sites, sites_over_limit) = draft.import_unique_sites(parsed.domains);
    let (added_url_patterns, url_patterns_over_limit) =
        draft.import_unique_url_patterns(parsed.url_patterns);
    let (
        added_exceptions,
        exceptions_over_limit,
        mut ignored_exceptions,
        mut ignored_exceptions_reason,
    ) = if parsed.exceptions.is_empty() {
        (0, 0, 0, None)
    } else if draft.config.website_mode != WebsiteMode::Block {
        (
            0,
            0,
            parsed.exceptions.len(),
            Some(IgnoredExceptionsReason::AllowOnlyMode),
        )
    } else if !draft.can_add_exceptions() {
        (
            0,
            0,
            parsed.exceptions.len(),
            Some(IgnoredExceptionsReason::LockedBlock),
        )
    } else {
        let (added, over) = draft.import_unique_exceptions(parsed.exceptions);
        (added, over, 0, None)
    };
    let (added_url_pattern_exceptions, url_pattern_exceptions_over_limit) =
        if parsed.url_pattern_exceptions.is_empty() {
            (0, 0)
        } else if !draft.can_add_url_pattern_exceptions() {
            ignored_exceptions += parsed.url_pattern_exceptions.len();
            if ignored_exceptions_reason.is_none() {
                ignored_exceptions_reason = Some(IgnoredExceptionsReason::LockedBlock);
            }
            (0, 0)
        } else {
            draft.import_unique_url_pattern_exceptions(parsed.url_pattern_exceptions)
        };
    ImportFeedback {
        added_sites,
        sites_over_limit,
        added_exceptions,
        exceptions_over_limit,
        added_url_patterns,
        url_patterns_over_limit,
        added_url_pattern_exceptions,
        url_pattern_exceptions_over_limit,
        ignored_exceptions,
        ignored_exceptions_reason,
        ignored_window_titles: parsed.ignored_window_titles,
        ignored_apps: parsed.ignored_apps,
        ignored_usage_limits: parsed.ignored_usage_limits,
        skipped: parsed.skipped,
    }
}

fn handle_import_result(
    ed: &Rc<Editor>,
    result: Result<lists::ParsedDomainList, ReadImportError>,
    cancellable: &gio::Cancellable,
    focus_guard: &AsyncFocusGuard,
) {
    match result {
        Ok(parsed) => {
            let feedback = apply_imported_list(&mut ed.draft.borrow_mut(), parsed);
            render_sites(ed);
            render_exceptions(ed);
            render_url_patterns(ed);
            ed.site_error.clear();
            let msg = format_import_feedback(feedback);
            ed.site_status.set(&msg);
            finish_import_guard(ed, cancellable, focus_guard);
        }
        Err(ReadImportError::Cancelled) => {}
        Err(ReadImportError::TooLarge(limit)) => {
            finish_import_guard(ed, cancellable, focus_guard);
            ed.site_status.clear();
            ed.site_error.set_for(
                &ed.import_sites,
                &format!(
                    "Couldn't read the file: file exceeds the {} MiB import limit",
                    limit / (1024 * 1024)
                ),
            );
        }
        Err(ReadImportError::Io(e)) => {
            finish_import_guard(ed, cancellable, focus_guard);
            ed.site_status.clear();
            ed.site_error.set_for(
                &ed.import_sites,
                &crate::util::log_and_format_file_read_error(&e),
            );
        }
    }
}

pub(super) fn import_sites(ed: &Rc<Editor>) {
    if ed.importing.get() || !ed.draft.borrow().can_add_sites() {
        return;
    }
    let dialog = build_import_file_dialog();
    let focus_guard = AsyncFocusGuard::capture(&ed.import_sites);
    let cancellable = gio::Cancellable::new();
    ed.importing.set(true);
    ed.import_sites.set_sensitive(false);
    *ed.import_cancellable.borrow_mut() = Some(cancellable.clone());

    let ed_weak = Rc::downgrade(ed);
    let sites_weak = ed.sites.downgrade();
    let cancellable_cb = cancellable.clone();
    dialog.open(
        Some(&ed.ctx.window.clone()),
        Some(&cancellable),
        move |res| {
            let Ok(file) = res else {
                if !cancellable_cb.is_cancelled()
                    && let Some(ed) = ed_weak.upgrade()
                {
                    finish_import_guard(&ed, &cancellable_cb, &focus_guard);
                }
                return;
            };
            let ed_weak = ed_weak.clone();
            let sites_weak = sites_weak.clone();
            let cancellable = cancellable_cb.clone();
            let focus_guard = focus_guard.clone();
            glib::spawn_future_local(async move {
                let result = import_file_async(file, MAX_IMPORT_BYTES, cancellable.clone()).await;
                if cancellable.is_cancelled() {
                    return;
                }
                let (Some(ed), Some(_sites)) = (ed_weak.upgrade(), sites_weak.upgrade()) else {
                    return;
                };
                handle_import_result(&ed, result, &cancellable, &focus_guard);
            });
        },
    );
}
