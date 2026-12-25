//! Deduplicated screen reader announcement tracking and plain-text formatting.

use gtk::AccessibleAnnouncementPriority;
use std::collections::HashMap;

/// Tracks the last observed state per semantic key so 1-second daemon polls
/// only trigger screen reader announcements when something actually changes.
#[derive(Default)]
pub struct Announcer {
    seen: HashMap<&'static str, String>,
}

impl Announcer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `state` for `key` and return whether an announcement should be
    /// emitted.
    ///
    /// On the first observation of `key`, returns `announce_initial` (false
    /// suppresses startup bursts; true allows urgent startup alerts such as
    /// service offline or version mismatch). On subsequent calls, returns true
    /// only when `state` differs from the previously recorded value.
    pub fn check_change(&mut self, key: &'static str, state: &str, announce_initial: bool) -> bool {
        match self.seen.get(key) {
            None => {
                self.seen.insert(key, state.to_string());
                announce_initial
            }
            Some(prev) if prev == state => false,
            Some(_) => {
                self.seen.insert(key, state.to_string());
                true
            }
        }
    }

    /// Record `state` for `key` without triggering an announcement.
    pub fn record(&mut self, key: &'static str, state: &str) {
        self.seen.insert(key, state.to_string());
    }

    /// Clear any recorded state for `key` so a reopened view announces fresh transitions.
    pub fn clear(&mut self, key: &'static str) {
        self.seen.remove(key);
    }

    /// Return whether `key` currently has a recorded announcement state.
    #[cfg(test)]
    pub fn has_key(&self, key: &str) -> bool {
        self.seen.contains_key(key)
    }
}

/// Count how many pre-lowercased haystacks match `query` (case-insensitive).
pub fn count_search_matches(haystacks: &[String], query: &str) -> usize {
    let q = query.to_lowercase();
    if q.is_empty() {
        haystacks.len()
    } else {
        haystacks.iter().filter(|h| h.contains(q.as_str())).count()
    }
}

/// Plain-text screen reader summary for filtered app search results.
pub fn format_search_announcement(count: usize, tab_label: &str) -> String {
    match count {
        0 => format!("No matching {tab_label} apps"),
        1 => format!("1 matching {tab_label} app"),
        n => format!("{n} matching {tab_label} apps"),
    }
}

/// Plain-text screen reader summary for the start-block duration and end time.
pub fn format_duration_announcement(duration: &str, ends: &str) -> String {
    format!("{duration}, {ends}")
}

/// Whether the active `GtkATContext` implementation provides the `announce`
/// vfunc.
///
/// Upstream GTK 4's `gtk_accessible_announce()` invokes
/// `GTK_AT_CONTEXT_GET_CLASS(context)->announce` without a null check, which
/// segfaults on accessibility backends that do not implement `announce` (such
/// as `GtkAccessKitContext` on Windows or `GtkTestATContext` when AT-SPI is
/// unavailable).
pub(crate) fn at_context_supports_announce(type_name: &str) -> bool {
    matches!(type_name, "GtkAtSpiContext" | "GtkMacOSATContext")
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordedAnnouncement {
    pub(crate) widget: gtk::Widget,
    pub(crate) message: String,
    pub(crate) priority: AccessibleAnnouncementPriority,
}

#[cfg(test)]
thread_local! {
    static RECORDED_ANNOUNCEMENTS: std::cell::RefCell<Option<Vec<RecordedAnnouncement>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn capture_announcements<F: FnOnce()>(f: F) -> Vec<RecordedAnnouncement> {
    struct Reset(Option<Vec<RecordedAnnouncement>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            RECORDED_ANNOUNCEMENTS.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }

    let prev = RECORDED_ANNOUNCEMENTS.with(|slot| slot.borrow_mut().replace(Vec::new()));
    let _reset = Reset(prev);
    f();
    RECORDED_ANNOUNCEMENTS.with(|slot| slot.borrow_mut().take().unwrap_or_default())
}

/// Safely emit a screen reader announcement on `widget` when the window is
/// mapped and the active GTK accessibility backend implements `announce`.
pub fn announce_widget(
    widget: &impl gtk::prelude::IsA<gtk::Widget>,
    message: &str,
    priority: AccessibleAnnouncementPriority,
) {
    use gtk::prelude::{AccessibleExt, Cast, ObjectExt, WidgetExt};

    let widget = widget.upcast_ref::<gtk::Widget>();
    if message.trim().is_empty() || !widget.is_mapped() {
        return;
    }
    #[cfg(test)]
    RECORDED_ANNOUNCEMENTS.with(|slot| {
        if let Some(entries) = slot.borrow_mut().as_mut() {
            entries.push(RecordedAnnouncement {
                widget: widget.clone(),
                message: message.to_string(),
                priority,
            });
        }
    });
    let at = widget.at_context();
    if at_context_supports_announce(at.type_().name()) {
        widget.announce(message, priority);
    }
}

#[cfg(test)]
mod tests;
