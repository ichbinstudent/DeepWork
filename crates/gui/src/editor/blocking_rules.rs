//! Website and application controls for the block editor.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use deepwork_core::lists;
use deepwork_core::model::{AppMode, MAX_WEBSITES, WebsiteMode};
use deepwork_core::protocol::{Capabilities, WebsiteAllowlistCoverage};
use gtk::{gio, glib};

use super::Editor;
use crate::a11y;
use crate::announce::format_domain_search_announcement;
use crate::apps;
use crate::dialogs;
use crate::util::{
    decorative_gicon, decorative_icon, icon_button_labeled, plural, rebuild_listbox,
    set_control_name, set_row_key,
};

pub(super) const PAGE_SIZE: usize = 100;
pub(super) const SEARCH_THRESHOLD: usize = 10;
const SEARCH_ANNOUNCE_DEBOUNCE: Duration = Duration::from_millis(300);

pub(super) struct DomainPage<'a> {
    pub(super) visible: Vec<&'a str>,
    pub(super) matched_total: usize,
    pub(super) remaining: usize,
}

pub(super) fn slice_domains<'a>(
    domains: &'a [String],
    query: &str,
    limit: usize,
) -> DomainPage<'a> {
    let q = query.trim().to_lowercase();
    let mut matched_total = 0usize;
    let mut visible = Vec::with_capacity(limit.min(domains.len()));
    for site in domains.iter().rev() {
        if q.is_empty() || site.to_lowercase().contains(q.as_str()) {
            if visible.len() < limit {
                visible.push(site.as_str());
            }
            matched_total += 1;
        }
    }
    let remaining = matched_total.saturating_sub(visible.len());
    DomainPage {
        visible,
        matched_total,
        remaining,
    }
}

fn schedule_debounced_announce(
    slot: &RefCell<Option<glib::SourceId>>,
    ed: &Rc<Editor>,
    build_msg: impl Fn(&Editor) -> Option<String> + 'static,
) {
    if let Some(id) = slot.borrow_mut().take() {
        id.remove();
    }
    let ed_weak = Rc::downgrade(ed);
    let id = glib::timeout_add_local_once(SEARCH_ANNOUNCE_DEBOUNCE, move || {
        let Some(ed) = ed_weak.upgrade() else {
            return;
        };
        if let Some(msg) = build_msg(&ed) {
            ed.ctx
                .announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
        }
    });
    *slot.borrow_mut() = Some(id);
}

fn schedule_sites_announce(ed: &Rc<Editor>) {
    schedule_debounced_announce(&ed.sites_announce_timer, ed, |ed| {
        ed.sites_announce_timer.borrow_mut().take();
        if !ed.sites_search.is_visible() {
            return None;
        }
        let query = ed.sites_search.text();
        let draft = ed.draft.borrow();
        let page = slice_domains(&draft.config.websites, query.as_str(), 0);
        let (singular, plural_label) = match draft.config.website_mode {
            WebsiteMode::Block => ("website", "websites"),
            WebsiteMode::Allow => ("allowed website", "allowed websites"),
        };
        Some(format_domain_search_announcement(
            page.matched_total,
            singular,
            plural_label,
        ))
    });
}

fn schedule_exceptions_announce(ed: &Rc<Editor>) {
    schedule_debounced_announce(&ed.exceptions_announce_timer, ed, |ed| {
        ed.exceptions_announce_timer.borrow_mut().take();
        if !ed.exceptions_search.is_visible() {
            return None;
        }
        let query = ed.exceptions_search.text();
        let draft = ed.draft.borrow();
        let page = slice_domains(&draft.config.website_exceptions, query.as_str(), 0);
        Some(format_domain_search_announcement(
            page.matched_total,
            "website exception",
            "website exceptions",
        ))
    });
}

fn platform_label(caps: &Capabilities) -> &str {
    if caps.os.is_empty() {
        "this system"
    } else {
        caps.os.as_str()
    }
}

fn website_group_description(mode: WebsiteMode, caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match mode {
        WebsiteMode::Block => "Blocked in every browser. Subdomains are included.".to_string(),
        WebsiteMode::Allow => match caps.website_allowlist_coverage() {
            WebsiteAllowlistCoverage::Full => {
                "Every other website is blocked while the block is on. Subdomains are included; \
                 websites of filter lists stay blocked."
                    .to_string()
            }
            WebsiteAllowlistCoverage::BrowserOnly => {
                match (caps.chromium_policies, caps.firefox_policies) {
                    (true, true) => format!(
                        "Every other website is blocked in Chrome, Edge, Brave, Chromium, and \
                         Firefox while the block is on. Subdomains are included; websites of \
                         filter lists stay blocked. System-wide HTTPS filtering isn't available \
                         on {os}, so unmanaged browsers and other apps can bypass this allowlist. \
                         Restart already-open Firefox windows for policy changes to take effect."
                    ),
                    (false, true) => format!(
                        "Every other website is blocked in Firefox only while the block is on. \
                         Subdomains are included; websites of filter lists stay blocked. \
                         System-wide HTTPS filtering and Chromium policies aren't available on \
                         {os}, so Chrome, Edge, Brave, Safari, other unmanaged browsers, and \
                         other apps can bypass this allowlist. Restart already-open Firefox \
                         windows for policy changes to take effect."
                    ),
                    (true, false) => format!(
                        "Every other website is blocked in Chrome, Edge, Brave, and Chromium \
                         while the block is on. Subdomains are included; websites of filter lists \
                         stay blocked. System-wide HTTPS filtering isn't available on {os}, so \
                         Firefox, other unmanaged browsers, and other apps can bypass this \
                         allowlist."
                    ),
                    (false, false) => format!(
                        "Every other website is blocked in supported browsers while the block is \
                         on. Subdomains are included; websites of filter lists stay blocked. \
                         System-wide HTTPS filtering isn't available on {os}, so unmanaged \
                         browsers and other apps can bypass this allowlist. Restart already-open \
                         Firefox windows for policy changes to take effect."
                    ),
                }
            }
            WebsiteAllowlistCoverage::None => format!(
                "Blocking all websites except these isn't available on {os} yet. \
                 Websites of filter lists are still blocked."
            ),
        },
    }
}

fn allow_only_subtitle(caps: &Capabilities) -> String {
    let os = platform_label(caps);
    match caps.website_allowlist_coverage() {
        WebsiteAllowlistCoverage::Full => {
            "Only the websites on the list may be reached".to_string()
        }
        WebsiteAllowlistCoverage::BrowserOnly => {
            match (caps.chromium_policies, caps.firefox_policies) {
                (true, true) => format!(
                    "Applies to Chrome, Edge, Brave, Chromium, and Firefox on {os} — unmanaged \
                     browsers aren't filtered and already-open Firefox windows must restart"
                ),
                (false, true) => format!(
                    "Applies to Firefox only on {os} — Chrome, Safari, and other unmanaged \
                     browsers aren't filtered, and already-open Firefox windows must restart"
                ),
                (true, false) => format!(
                    "Applies to Chromium-based browsers only on {os} — Firefox and other \
                     unmanaged browsers aren't filtered"
                ),
                (false, false) => format!(
                    "Applies to supported browsers only on {os} — unmanaged browsers aren't \
                     filtered and already-open Firefox windows must restart"
                ),
            }
        }
        WebsiteAllowlistCoverage::None => {
            format!("Isn't available on {os} yet — turn off to block specific websites instead")
        }
    }
}

fn render_sites(ed: &Rc<Editor>) {
    let (total, mode, can_add, can_clear) = {
        let draft = ed.draft.borrow();
        (
            draft.config.websites.len(),
            draft.config.website_mode,
            draft.can_add_sites(),
            !draft.locked || draft.original.website_mode == WebsiteMode::Allow,
        )
    };
    let show_search = total > SEARCH_THRESHOLD;
    let search_label = match mode {
        WebsiteMode::Block => "Search websites",
        WebsiteMode::Allow => "Search allowed websites",
    };
    ed.sites_search.set_placeholder_text(Some(search_label));
    a11y::set_label(&ed.sites_search, search_label);
    ed.sites_search.set_visible(show_search);
    if !show_search {
        ed.sites_page_limit.set(PAGE_SIZE);
        if !ed.sites_search.text().is_empty() {
            ed.sites_search.set_text("");
        }
    }
    let query = if show_search {
        ed.sites_search.text().to_string()
    } else {
        String::new()
    };
    let limit = ed.sites_page_limit.get().max(PAGE_SIZE);
    let (visible, matched_total, remaining) = {
        let draft = ed.draft.borrow();
        let page = slice_domains(&draft.config.websites, &query, limit);
        let visible: Vec<_> = page
            .visible
            .into_iter()
            .map(|site| (site.to_string(), draft.removable_site(site)))
            .collect();
        (visible, page.matched_total, page.remaining)
    };
    let caps = ed.ctx.store.capabilities();
    let description = website_group_description(mode, &caps);
    let (title, add_title, empty_label) = match mode {
        WebsiteMode::Block => (
            "Websites",
            "Add website, e.g. reddit.com",
            format_domain_search_announcement(0, "website", "websites"),
        ),
        WebsiteMode::Allow => (
            "Allowed websites",
            "Allow website, e.g. docs.rs",
            format_domain_search_announcement(0, "allowed website", "allowed websites"),
        ),
    };
    if ed.sites_group.is_sensitive() {
        ed.sites_group.set_description(Some(&description));
    }
    ed.add_site.set_title(add_title);
    ed.add_site.set_sensitive(can_add);
    ed.import_sites
        .set_sensitive(can_add && !ed.importing.get());
    ed.sites_group.set_title(&if total == 0 {
        title.to_string()
    } else {
        format!("{title} ({total})")
    });
    ed.exceptions_group.set_visible(mode == WebsiteMode::Block);
    rebuild_listbox(
        &ed.sites,
        &[ed.sites_search.upcast_ref(), ed.add_site.upcast_ref()],
        |sites_box| {
            sites_box.set_visible(total > 0);
            if total > 0 && matched_total == 0 {
                let empty = adw::ActionRow::builder().title(&empty_label).build();
                set_row_key(&empty, "__empty__");
                empty.add_css_class("muted-text");
                sites_box.append(&empty);
            }
            for (site, removable) in visible {
                let row = adw::ActionRow::builder().title(site.as_str()).build();
                set_row_key(&row, &site);
                row.add_prefix(&decorative_icon("dw-globe-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove website {site}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(removable);
                let ed2 = ed.clone();
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_site(&site);
                    render_sites(&ed2);
                });
                row.add_suffix(&rm);
                sites_box.append(&row);
            }
            if remaining > 0 {
                let more = adw::ButtonRow::builder()
                    .title(format!("Show more ({remaining} remaining)"))
                    .build();
                set_row_key(&more, "__more__");
                let ed2 = ed.clone();
                more.connect_activated(move |_| {
                    ed2.sites_page_limit
                        .set(ed2.sites_page_limit.get().saturating_add(PAGE_SIZE));
                    render_sites(&ed2);
                });
                sites_box.append(&more);
            }
            if total > SEARCH_THRESHOLD && can_clear {
                let clear = adw::ButtonRow::builder()
                    .title("Remove All Websites")
                    .start_icon_name("edit-clear-all-symbolic")
                    .build();
                set_row_key(&clear, "__clear__");
                clear.add_css_class("destructive-action");
                let ed2 = ed.clone();
                clear.connect_activated(move |_| {
                    let count = ed2.draft.borrow().config.websites.len();
                    let d = adw::AlertDialog::new(
                        Some("Remove all websites?"),
                        Some(&format!(
                            "This will remove {} from this block. You can still cancel by leaving \
                             the editor without saving.",
                            plural(count, "website", "websites")
                        )),
                    );
                    d.add_response("cancel", "Cancel");
                    d.add_response("remove", "Remove All");
                    d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                    d.set_default_response(Some("cancel"));
                    d.set_close_response("cancel");
                    let ed3 = ed2.clone();
                    d.connect_response(None, move |_, r| {
                        if r == "remove" {
                            ed3.draft.borrow_mut().clear_sites();
                            render_sites(&ed3);
                        }
                    });
                    d.present(Some(&ed2.ctx.window));
                });
                sites_box.append(&clear);
            }
        },
    );
}

fn render_exceptions(ed: &Rc<Editor>) {
    let (total, can_add) = {
        let draft = ed.draft.borrow();
        (
            draft.config.website_exceptions.len(),
            draft.can_add_exceptions(),
        )
    };
    let show_search = total > SEARCH_THRESHOLD;
    ed.exceptions_search.set_visible(show_search);
    if !show_search {
        ed.exceptions_page_limit.set(PAGE_SIZE);
        if !ed.exceptions_search.text().is_empty() {
            ed.exceptions_search.set_text("");
        }
    }
    let query = if show_search {
        ed.exceptions_search.text().to_string()
    } else {
        String::new()
    };
    let limit = ed.exceptions_page_limit.get().max(PAGE_SIZE);
    let (visible, matched_total, remaining) = {
        let draft = ed.draft.borrow();
        let page = slice_domains(&draft.config.website_exceptions, &query, limit);
        let visible: Vec<_> = page
            .visible
            .into_iter()
            .map(|site| (site.to_string(), draft.removable_exception(site)))
            .collect();
        (visible, page.matched_total, page.remaining)
    };
    let empty_label =
        format_domain_search_announcement(0, "website exception", "website exceptions");
    ed.add_exception.set_sensitive(can_add);
    ed.exceptions_group.set_title(&if total == 0 {
        "Website exceptions".to_string()
    } else {
        format!("Website exceptions ({total})")
    });
    rebuild_listbox(
        &ed.exceptions,
        &[
            ed.exceptions_search.upcast_ref(),
            ed.add_exception.upcast_ref(),
        ],
        |exceptions_box| {
            exceptions_box.set_visible(total > 0);
            if total > 0 && matched_total == 0 {
                let empty = adw::ActionRow::builder().title(&empty_label).build();
                set_row_key(&empty, "__empty__");
                empty.add_css_class("muted-text");
                exceptions_box.append(&empty);
            }
            for (site, removable) in visible {
                let row = adw::ActionRow::builder().title(site.as_str()).build();
                set_row_key(&row, &site);
                row.add_prefix(&decorative_icon("dw-globe-symbolic"));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove website exception {site}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(removable);
                let ed2 = ed.clone();
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_exception(&site);
                    render_exceptions(&ed2);
                });
                row.add_suffix(&rm);
                exceptions_box.append(&row);
            }
            if remaining > 0 {
                let more = adw::ButtonRow::builder()
                    .title(format!("Show more ({remaining} remaining)"))
                    .build();
                set_row_key(&more, "__more__");
                let ed2 = ed.clone();
                more.connect_activated(move |_| {
                    ed2.exceptions_page_limit
                        .set(ed2.exceptions_page_limit.get().saturating_add(PAGE_SIZE));
                    render_exceptions(&ed2);
                });
                exceptions_box.append(&more);
            }
        },
    );
}

/// Maximum file size accepted by `Import…` (32 MiB) so accidentally picking
/// a huge binary file cannot exhaust memory.
const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug)]
enum ReadImportError {
    Cancelled,
    TooLarge(usize),
    Io(glib::Error),
}

fn classify_gio_error(err: glib::Error) -> ReadImportError {
    if err.matches(gio::IOErrorEnum::Cancelled) {
        ReadImportError::Cancelled
    } else {
        ReadImportError::Io(err)
    }
}

async fn read_file_bounded_async(
    file: &gio::File,
    max_bytes: usize,
    cancellable: &gio::Cancellable,
) -> Result<Vec<u8>, ReadImportError> {
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    let (tx, rx) = async_channel::bounded(1);
    file.read_async(glib::Priority::DEFAULT, Some(cancellable), move |res| {
        let _ = tx.send_blocking(res);
    });
    let stream = match rx.recv().await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return Err(classify_gio_error(e)),
        Err(_) => return Err(ReadImportError::Cancelled),
    };

    let mut buf = Vec::new();
    loop {
        if cancellable.is_cancelled() {
            stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
            return Err(ReadImportError::Cancelled);
        }
        let remaining = max_bytes.saturating_sub(buf.len());
        let chunk_len = READ_CHUNK_BYTES.min(remaining + 1);
        let (tx, rx) = async_channel::bounded(1);
        stream.read_bytes_async(
            chunk_len,
            glib::Priority::DEFAULT,
            Some(cancellable),
            move |res| {
                let _ = tx.send_blocking(res);
            },
        );
        let chunk = match rx.recv().await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(e)) => {
                stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
                return Err(classify_gio_error(e));
            }
            Err(_) => {
                stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
                return Err(ReadImportError::Cancelled);
            }
        };
        if chunk.is_empty() {
            break;
        }
        if buf.len() + chunk.len() > max_bytes {
            stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
            return Err(ReadImportError::TooLarge(max_bytes));
        }
        buf.extend_from_slice(&chunk);
    }
    stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
    Ok(buf)
}

async fn import_file_async(
    file: gio::File,
    max_bytes: usize,
    cancellable: gio::Cancellable,
) -> Result<(Vec<String>, usize), ReadImportError> {
    let bytes = read_file_bounded_async(&file, max_bytes, &cancellable).await?;
    if cancellable.is_cancelled() {
        return Err(ReadImportError::Cancelled);
    }
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let text = String::from_utf8_lossy(&bytes);
        let parsed = lists::parse_domain_list(&text);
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

fn finish_import_guard(ed: &Editor, cancellable: &gio::Cancellable) {
    let mut slot = ed.import_cancellable.borrow_mut();
    if slot.as_ref() == Some(cancellable) {
        *slot = None;
    }
    ed.importing.set(false);
    ed.import_sites
        .set_sensitive(ed.draft.borrow().can_add_sites());
}

pub(crate) fn format_import_summary(added: usize, over_limit: usize, skipped: usize) -> String {
    let mut msg = format!("Imported {}", plural(added, "website", "websites"));
    if over_limit > 0 {
        msg.push_str(&format!(", {over_limit} over the limit of {MAX_WEBSITES}"));
    }
    if skipped > 0 {
        msg.push_str(&format!(", skipped {}", plural(skipped, "line", "lines")));
    }
    msg.push_str(". Save to apply.");
    msg
}

fn import_sites(ed: &Rc<Editor>) {
    if ed.importing.get() || !ed.draft.borrow().can_add_sites() {
        return;
    }
    let lists_filter = gtk::FileFilter::new();
    lists_filter.set_name(Some("Domain lists"));
    lists_filter.add_mime_type("text/plain");
    lists_filter.add_pattern("hosts*");
    lists_filter.add_pattern("*.txt");
    lists_filter.add_pattern("*.list");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&lists_filter);
    filters.append(&all);
    let dialog = gtk::FileDialog::builder()
        .title("Import Websites")
        .modal(true)
        .filters(&filters)
        .build();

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
                    finish_import_guard(&ed, &cancellable_cb);
                }
                return;
            };
            let ed_weak = ed_weak.clone();
            let sites_weak = sites_weak.clone();
            let cancellable = cancellable_cb.clone();
            glib::spawn_future_local(async move {
                let result = import_file_async(file, MAX_IMPORT_BYTES, cancellable.clone()).await;
                if cancellable.is_cancelled() {
                    return;
                }
                let (Some(ed), Some(_sites)) = (ed_weak.upgrade(), sites_weak.upgrade()) else {
                    return;
                };
                match result {
                    Ok((domains, skipped)) => {
                        finish_import_guard(&ed, &cancellable);
                        let added = ed.draft.borrow_mut().import_unique_sites(domains);
                        render_sites(&ed);
                        ed.site_error.clear();
                        let msg = format_import_summary(added.0, added.1, skipped);
                        ed.site_status.set(&msg);
                    }
                    Err(ReadImportError::Cancelled) => {}
                    Err(ReadImportError::TooLarge(limit)) => {
                        finish_import_guard(&ed, &cancellable);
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
                        finish_import_guard(&ed, &cancellable);
                        ed.site_status.clear();
                        ed.site_error
                            .set_for(&ed.import_sites, &format!("Couldn't read the file: {e}"));
                    }
                }
            });
        },
    );
}

pub(super) fn render_apps(ed: &Rc<Editor>) {
    let (list, mode) = {
        let draft = ed.draft.borrow();
        (draft.config.apps.clone(), draft.config.app_mode)
    };
    let caps = ed.ctx.store.capabilities();
    let (title, description, add) = match mode {
        AppMode::Block => (
            "Applications",
            "Closed as soon as they start while the block is on.".to_string(),
            "Add by process name, e.g. steam",
        ),
        AppMode::Allow if caps.app_allowlist => (
            "Allowed applications",
            if cfg!(target_os = "linux") {
                "Every other app is closed while the block is on. On Linux, allowed apps \
                 must be root-owned system executables (symlinks resolve automatically; \
                 Flatpak and user-installed apps cannot be added). Your desktop and system \
                 services keep running; apps of filter lists stay blocked."
            } else {
                "Every other app is closed while the block is on. Your desktop and system \
                 services keep running; apps of filter lists stay blocked."
            }
            .to_string(),
            if cfg!(target_os = "linux") {
                "Allow by executable path, e.g. /usr/bin/firefox"
            } else {
                "Allow by process name, e.g. heptabase"
            },
        ),
        AppMode::Allow => (
            "Allowed applications",
            format!(
                "Blocking all apps except these isn't available on {} yet. \
                 Apps of filter lists are still blocked.",
                caps.os
            ),
            "Allow by process name, e.g. heptabase",
        ),
    };
    if ed.apps_group.is_sensitive() {
        ed.apps_group.set_description(Some(&description));
    }
    ed.add_app.set_title(add);
    ed.add_app.set_sensitive(ed.draft.borrow().can_add_apps());
    ed.choose_app
        .set_sensitive(ed.draft.borrow().can_add_apps());
    ed.apps_group.set_title(&if list.is_empty() {
        title.to_string()
    } else {
        format!("{title} ({})", list.len())
    });
    rebuild_listbox(
        &ed.apps,
        &[ed.add_app.upcast_ref(), ed.choose_app.upcast_ref()],
        |apps_box| {
            apps_box.set_visible(!list.is_empty());
            for rule in list.iter().rev() {
                let (name, icon) = apps::describe_rule(rule, &ed.installed.borrow());
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&name).as_str())
                    .build();
                set_row_key(&row, rule);
                if name != *rule {
                    row.set_subtitle(&glib::markup_escape_text(rule));
                }
                row.add_prefix(&decorative_gicon(
                    icon.as_ref(),
                    "application-x-executable-symbolic",
                    24,
                ));
                let rm = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove",
                    &format!("Remove app {name}"),
                );
                set_control_name(&rm, "remove");
                rm.set_sensitive(ed.draft.borrow().removable_app(rule));
                let (ed2, rule) = (ed.clone(), rule.clone());
                rm.connect_clicked(move |_| {
                    ed2.draft.borrow_mut().remove_app(&rule);
                    render_apps(&ed2);
                });
                row.add_suffix(&rm);
                apps_box.append(&row);
            }
        },
    );
}

pub(super) fn commit_pending_site(ed: &Rc<Editor>) -> bool {
    let text = ed.add_site.text().to_string();
    if text.trim().is_empty() {
        return true;
    }
    match ed.draft.borrow_mut().add_sites(&text) {
        Ok(()) => {
            ed.add_site.set_text("");
            ed.site_error.clear();
            render_sites(ed);
            true
        }
        Err(e) => {
            ed.site_error.set_for(&ed.add_site, &e);
            false
        }
    }
}

pub(super) fn commit_pending_exception(ed: &Rc<Editor>) -> bool {
    if ed.draft.borrow().config.website_mode != WebsiteMode::Block {
        return true;
    }
    let text = ed.add_exception.text().to_string();
    if text.trim().is_empty() {
        return true;
    }
    match ed.draft.borrow_mut().add_exceptions(&text) {
        Ok(()) => {
            ed.add_exception.set_text("");
            ed.exception_error.clear();
            render_exceptions(ed);
            true
        }
        Err(e) => {
            ed.exception_error.set(&e);
            false
        }
    }
}

pub(super) fn commit_pending_app(ed: &Rc<Editor>) -> bool {
    let text = ed.add_app.text().trim().to_string();
    if text.is_empty() {
        return true;
    }
    #[cfg(target_os = "linux")]
    let text = {
        let allow_mode = ed.draft.borrow().config.app_mode == AppMode::Allow;
        if allow_mode {
            match deepwork_core::model::resolve_linux_allow_path(&text) {
                Ok(canonical) => canonical,
                Err(e) => {
                    ed.app_error.set(&e.0);
                    return false;
                }
            }
        } else {
            text
        }
    };
    match ed.draft.borrow_mut().add_apps(&[text]) {
        Ok(()) => {
            ed.add_app.set_text("");
            ed.app_error.clear();
            render_apps(ed);
            true
        }
        Err(e) => {
            ed.app_error.set(&e);
            false
        }
    }
}

pub(super) fn build_website_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let (mode, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.website_mode, draft.locked)
    };
    let allow_only = adw::SwitchRow::builder()
        .title("Block all websites except these")
        .subtitle(allow_only_subtitle(caps))
        .active(mode == WebsiteMode::Allow)
        .sensitive(!locked && (caps.website_allowlist || mode == WebsiteMode::Allow))
        .visible(caps.website_allowlist || mode == WebsiteMode::Allow)
        .build();
    {
        let ed = ed.clone();
        allow_only.connect_active_notify(move |row| {
            let mode = if row.is_active() {
                WebsiteMode::Allow
            } else {
                WebsiteMode::Block
            };
            if ed.draft.borrow_mut().set_website_mode(mode) {
                ed.sites_page_limit.set(PAGE_SIZE);
                if !ed.sites_search.text().is_empty() {
                    ed.sites_search.set_text("");
                }
                render_sites(&ed);
            }
        });
    }
    ed.sites_group.add(&allow_only);
    let add_site = ed.add_site.clone();
    ed.site_error.clear_on_changed(&add_site);
    let import = ed.import_sites.clone();
    import.add_css_class("flat");
    {
        let ed = ed.clone();
        import.connect_clicked(move |_| import_sites(&ed));
    }
    ed.sites_group.set_header_suffix(Some(&import));
    {
        let ed = ed.clone();
        add_site.connect_apply(move |_| {
            commit_pending_site(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_site.connect_entry_activated(move |_| {
            commit_pending_site(&ed);
        });
    }
    ed.sites_group.add(&add_site);
    ed.sites_group.add(ed.site_error.widget());
    ed.sites_group.add(ed.site_status.widget());
    let sites_search = ed.sites_search.clone();
    {
        let ed = ed.clone();
        sites_search.connect_search_changed(move |_| {
            if !ed.sites_search.is_visible() {
                return;
            }
            ed.sites_page_limit.set(PAGE_SIZE);
            render_sites(&ed);
            schedule_sites_announce(&ed);
        });
    }
    ed.sites_group.add(&sites_search);
    ed.sites_group.add(&ed.sites);

    let add_exception = ed.add_exception.clone();
    ed.exception_error.clear_on_changed(&add_exception);
    {
        let ed = ed.clone();
        add_exception.connect_apply(move |_| {
            commit_pending_exception(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_exception.connect_entry_activated(move |_| {
            commit_pending_exception(&ed);
        });
    }
    ed.exceptions_group.add(&add_exception);
    ed.exceptions_group.add(ed.exception_error.widget());
    let exceptions_search = ed.exceptions_search.clone();
    {
        let ed = ed.clone();
        exceptions_search.connect_search_changed(move |_| {
            if !ed.exceptions_search.is_visible() {
                return;
            }
            ed.exceptions_page_limit.set(PAGE_SIZE);
            render_exceptions(&ed);
            schedule_exceptions_announce(&ed);
        });
    }
    ed.exceptions_group.add(&exceptions_search);
    ed.exceptions_group.add(&ed.exceptions);

    render_sites(ed);
    render_exceptions(ed);
}

pub(super) fn build_app_group(ed: &Rc<Editor>, caps: &Capabilities) {
    let (mode, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.app_mode, draft.locked)
    };
    let allow_only = adw::SwitchRow::builder()
        .title("Block all apps except these")
        .subtitle(if caps.app_allowlist {
            "Only the apps on the list may run".to_string()
        } else {
            format!(
                "Isn't available on {} yet — turn off to block specific apps instead",
                caps.os
            )
        })
        .active(mode == AppMode::Allow)
        .sensitive(!locked && (caps.app_allowlist || mode == AppMode::Allow))
        .visible(caps.app_allowlist || mode == AppMode::Allow)
        .build();
    {
        let ed = ed.clone();
        allow_only.connect_active_notify(move |row| {
            let mode = if row.is_active() {
                AppMode::Allow
            } else {
                AppMode::Block
            };
            if ed.draft.borrow_mut().set_app_mode(mode) {
                render_apps(&ed);
            }
        });
    }
    ed.apps_group.add(&allow_only);
    let add_app = ed.add_app.clone();
    ed.app_error.clear_on_changed(&add_app);
    let choose = ed.choose_app.clone();
    choose.add_css_class("flat");
    {
        let ed = ed.clone();
        choose.connect_clicked(move |_| {
            let (mode, selected, fixed) = {
                let draft = ed.draft.borrow();
                let fixed = if draft.locked && draft.original.app_mode == AppMode::Block {
                    draft.original.apps.clone()
                } else {
                    vec![]
                };
                (draft.config.app_mode, draft.config.apps.clone(), fixed)
            };
            if ed.installed.borrow().is_empty()
                && let Some(cached) = apps::cached_installed()
            {
                *ed.installed.borrow_mut() = apps::resolve_installed(cached);
            }
            let ed2 = ed.clone();
            let installed = ed.installed.borrow();
            dialogs::choose_app(
                &ed.ctx,
                &installed,
                mode,
                selected,
                fixed,
                move |entry, active| {
                    let result = if active {
                        if cfg!(target_os = "linux") && mode == AppMode::Allow {
                            match &entry.allow_path {
                                Some(path) => {
                                    ed2.draft.borrow_mut().add_apps(std::slice::from_ref(path))
                                }
                                None => Err(
                                    "Allow-only mode on Linux requires a root-owned system executable."
                                        .into(),
                                ),
                            }
                        } else {
                            ed2.draft.borrow_mut().add_apps(&entry.rules)
                        }
                    } else {
                        if cfg!(target_os = "linux") && mode == AppMode::Allow {
                            if let Some(path) = &entry.allow_path {
                                ed2.draft
                                    .borrow_mut()
                                    .remove_apps(std::slice::from_ref(path));
                            }
                        } else {
                            ed2.draft.borrow_mut().remove_apps(&entry.rules);
                        }
                        Ok(())
                    };
                    match result {
                        Ok(()) => {
                            ed2.app_error.clear();
                            render_apps(&ed2);
                            Ok(ed2.draft.borrow().config.apps.clone())
                        }
                        Err(e) => {
                            ed2.app_error.set(&e);
                            Err(e)
                        }
                    }
                },
            );
        });
    }
    ed.apps_group.set_header_suffix(Some(&choose));
    {
        let ed = ed.clone();
        add_app.connect_apply(move |_| {
            commit_pending_app(&ed);
        });
    }
    {
        let ed = ed.clone();
        add_app.connect_entry_activated(move |_| {
            commit_pending_app(&ed);
        });
    }
    ed.apps_group.add(&add_app);
    ed.apps_group.add(ed.app_error.widget());
    ed.apps_group.add(&ed.apps);
    render_apps(ed);
}

#[cfg(test)]
mod tests;
