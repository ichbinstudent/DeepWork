pub mod blocks;
pub mod dashboard;
pub mod freeze;
pub mod settings;
pub mod stats;

use adw::prelude::*;
use deepwork_core::protocol::{BlockStatus, Status};

use crate::util::signature;

/// Tracks structural changes in a status poll's block list so GTK `ListBox`
/// widgets are only rebuilt when something relevant actually changed.
pub(super) struct BlockListTracker<K> {
    initialized: bool,
    config_version: u64,
    blocks: Vec<K>,
    legacy_config_sig: String,
}

impl<K> Default for BlockListTracker<K> {
    fn default() -> Self {
        Self {
            initialized: false,
            config_version: 0,
            blocks: Vec::new(),
            legacy_config_sig: String::new(),
        }
    }
}

impl<K> BlockListTracker<K> {
    /// Returns `true` and updates tracked state when the block list or config
    /// changed since the last poll; returns `false` without allocating keys
    /// when nothing changed.
    pub(super) fn changed(
        &mut self,
        status: &Status,
        mut matches: impl FnMut(&K, &BlockStatus) -> bool,
        make_key: impl FnMut(&BlockStatus) -> K,
    ) -> bool {
        let legacy_sig = (status.config_version == 0).then(|| {
            signature(
                &status
                    .blocks
                    .iter()
                    .map(|b| (&b.id, &b.config))
                    .collect::<Vec<_>>(),
            )
        });
        let unchanged = self.initialized
            && self.config_version == status.config_version
            && legacy_sig
                .as_deref()
                .is_none_or(|ls| self.legacy_config_sig == ls)
            && self.blocks.len() == status.blocks.len()
            && self
                .blocks
                .iter()
                .zip(&status.blocks)
                .all(|(k, b)| matches(k, b));
        if unchanged {
            return false;
        }
        self.initialized = true;
        self.config_version = status.config_version;
        self.legacy_config_sig = legacy_sig.unwrap_or_default();
        self.blocks = status.blocks.iter().map(make_key).collect();
        true
    }
}

/// Header bar + scrollable, width-clamped content.
pub fn page_shell(content: &impl IsA<gtk::Widget>, header: &adw::HeaderBar) -> adw::ToolbarView {
    let clamp = adw::Clamp::builder()
        .maximum_size(880)
        .tightening_threshold(600)
        .child(content)
        .margin_top(24)
        .margin_bottom(32)
        .margin_start(16)
        .margin_end(16)
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(header);
    tv.set_content(Some(&scroller));
    tv
}

#[cfg(test)]
mod tests;
