//! Deduplicated screen reader announcement tracking and plain-text formatting.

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

#[cfg(test)]
mod tests;
