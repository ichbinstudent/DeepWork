//! Shared window context, navigation callback state, and block-editor lifecycle tracking.

use gtk::AccessibleAnnouncementPriority;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client;
use deepwork_core::protocol::BlockStatus;

use crate::announce::Announcer;
use crate::audio::AudioController;
use crate::dnd::DndController;
use crate::hotkeys::HotkeyController;
use crate::store::Store;

pub(super) type GoTo = Box<dyn Fn(&str)>;
type SettingsTabFn = Rc<dyn Fn(&str)>;
pub type DiscardAction = Rc<dyn Fn()>;
pub type ConfirmDiscardFn = Rc<dyn Fn(DiscardAction)>;

/// Focus target captured before pushing the block editor so popping restores
/// keyboard focus cleanly to the originating list row or trigger control.
#[derive(Clone, Default)]
pub struct EditorReturnTarget {
    pub block_id: Option<String>,
    pub row_index: i32,
    pub trigger: Option<gtk::glib::WeakRef<gtk::Widget>>,
}

/// Identifies what an open block editor page is editing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorTarget {
    New,
    Draft,
    Block(String),
}

struct ActiveEditor {
    page: adw::NavigationPage,
    target: EditorTarget,
    focus: Rc<dyn Fn()>,
}

struct EditorGuard {
    page: adw::NavigationPage,
    is_dirty: Rc<dyn Fn() -> bool>,
    confirm_discard: ConfirmDiscardFn,
}

struct NavState {
    go_to: RefCell<Option<GoTo>>,
    current_page: RefCell<String>,
}

impl NavState {
    fn new(initial_page: &str) -> Self {
        Self {
            go_to: RefCell::new(None),
            current_page: RefCell::new(initial_page.to_string()),
        }
    }
}

#[derive(Default)]
struct EditorState {
    return_target: RefCell<Option<EditorReturnTarget>>,
    guards: RefCell<Vec<EditorGuard>>,
    active: RefCell<Option<ActiveEditor>>,
}

/// Tracks custom list IDs with an in-flight URL refresh.
#[derive(Default)]
pub(crate) struct CustomListRefreshGuard {
    active: RefCell<HashSet<String>>,
}

impl CustomListRefreshGuard {
    pub(crate) fn begin(&self, id: &str) -> bool {
        self.active.borrow_mut().insert(id.to_string())
    }

    pub(crate) fn finish(&self, id: &str) -> bool {
        self.active.borrow_mut().remove(id)
    }

    pub(crate) fn is_refreshing(&self, id: &str) -> bool {
        self.active.borrow().contains(id)
    }
}

/// A toast showing `msg` as is. Toasts read markup by default, which would
/// blank messages naming a block like "R&D".
pub(crate) fn plain_toast(msg: &str) -> adw::Toast {
    adw::Toast::builder().title(msg).use_markup(false).build()
}

/// Everything pages need to talk to each other.
pub struct Ctx {
    pub store: Rc<Store>,
    pub hotkeys: Rc<HotkeyController>,
    pub dnd: Rc<DndController>,
    pub audio: Rc<AudioController>,
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    /// Navigation stack of the "Focus" page (the block editor is pushed here).
    pub blocks_nav: adw::NavigationView,
    /// Fires when the window gets narrow, so pages can adapt.
    pub narrow: adw::Breakpoint,
    /// Fires when the window gets compact, so pages can tighten padding and stack layouts.
    pub compact: adw::Breakpoint,
    nav: NavState,
    editor: EditorState,
    announcer: RefCell<Announcer>,
    refreshing_custom_lists: CustomListRefreshGuard,
    skip_next_freeze: RefCell<Option<Rc<dyn Fn()>>>,
    resume_freeze_schedule: RefCell<Option<Rc<dyn Fn()>>>,
    toggle_mini_timer: RefCell<Option<Rc<dyn Fn()>>>,
    settings_tab: RefCell<Option<SettingsTabFn>>,
}

impl Ctx {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        store: Rc<Store>,
        hotkeys: Rc<HotkeyController>,
        dnd: Rc<DndController>,
        audio: Rc<AudioController>,
        window: adw::ApplicationWindow,
        toasts: adw::ToastOverlay,
        breakpoints: (adw::Breakpoint, adw::Breakpoint),
        initial_page: &str,
    ) -> Rc<Self> {
        let (narrow, compact) = breakpoints;
        let ctx = Rc::new(Self {
            store,
            hotkeys,
            dnd,
            audio,
            window,
            toasts,
            blocks_nav: adw::NavigationView::new(),
            narrow,
            compact,
            nav: NavState::new(initial_page),
            editor: EditorState::default(),
            announcer: RefCell::new(Announcer::new()),
            refreshing_custom_lists: CustomListRefreshGuard::default(),
            skip_next_freeze: RefCell::new(None),
            resume_freeze_schedule: RefCell::new(None),
            toggle_mini_timer: RefCell::new(None),
            settings_tab: RefCell::new(None),
        });
        let ctx_pop = Rc::downgrade(&ctx);
        ctx.blocks_nav.connect_popped(move |nav, popped| {
            if let Some(ctx) = ctx_pop.upgrade() {
                ctx.on_blocks_nav_popped(nav, popped);
            }
        });
        ctx
    }

    fn on_blocks_nav_popped(&self, nav: &adw::NavigationView, popped: &adw::NavigationPage) {
        self.editor
            .guards
            .borrow_mut()
            .retain(|g| g.page != *popped);
        let mut active = self.editor.active.borrow_mut();
        let popped_active = active.as_ref().is_some_and(|e| e.page == *popped);
        let back_to_list = nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("list");
        if popped_active || back_to_list {
            *active = None;
        }
    }

    pub(super) fn set_go_to(&self, handler: GoTo) {
        *self.nav.go_to.borrow_mut() = Some(handler);
    }

    pub(super) fn set_current_page(&self, page: &str) {
        *self.nav.current_page.borrow_mut() = page.to_string();
    }

    fn show_toast(&self, msg: &str, priority: AccessibleAnnouncementPriority) {
        let t = plain_toast(msg);
        t.set_timeout(4);
        self.toasts.add_toast(t);
        self.announce(msg, priority);
    }

    pub fn toast(&self, msg: &str) {
        self.show_toast(msg, AccessibleAnnouncementPriority::Medium);
    }

    /// Show a non-blocking toast with an action button (such as "Undo") and
    /// announce the message to assistive technologies.
    pub fn toast_with_action(
        &self,
        msg: &str,
        button_label: &str,
        on_action: impl Fn() + 'static,
    ) -> adw::Toast {
        let t = plain_toast(msg);
        t.set_timeout(6);
        t.set_button_label(Some(button_label));
        let ran = std::cell::Cell::new(false);
        t.connect_button_clicked(move |_| {
            if !ran.replace(true) {
                on_action();
            }
        });
        self.toasts.add_toast(t.clone());
        self.announce(msg, AccessibleAnnouncementPriority::Medium);
        t
    }

    /// Show an error toast and announce it at high priority to assistive
    /// technologies without moving keyboard focus.
    pub fn toast_error(&self, msg: &str) {
        self.show_toast(msg, AccessibleAnnouncementPriority::High);
    }

    /// Say what failed, and why.
    pub fn toast_failure(&self, what: &str, err: &client::ClientError) {
        let why = crate::util::log_and_format_client_error(err);
        self.toast_error(format!("{what} {why}").trim_start());
    }

    /// Set a property of `object` as long as the window is narrow.
    pub fn when_narrow(
        &self,
        object: &impl IsA<gtk::glib::Object>,
        name: &str,
        value: impl ToValue,
    ) {
        for width in [&self.narrow, &self.compact] {
            width.add_setter(object, name, Some(&value.to_value()));
        }
    }

    /// Announce a status message immediately to assistive technologies without
    /// moving keyboard focus.
    pub fn announce(&self, message: &str, priority: AccessibleAnnouncementPriority) {
        crate::announce::announce_widget(&self.window, message, priority);
    }

    /// Announce a polled state transition for `key` when `state` changes.
    ///
    /// The first observation of `key` is recorded silently to avoid startup
    /// bursts. Returns true if an announcement was emitted.
    pub fn announce_change(
        &self,
        key: &'static str,
        state: &str,
        message: Option<&str>,
        priority: AccessibleAnnouncementPriority,
    ) -> bool {
        if self.announcer.borrow_mut().check_change(key, state, false)
            && let Some(msg) = message
            && !msg.trim().is_empty()
        {
            self.announce(msg, priority);
            return true;
        }
        false
    }

    /// Announce an urgent alert for `key` when `state` changes, including on
    /// the first observation (e.g. service offline or version mismatch at
    /// startup). Returns true if an announcement was emitted.
    pub fn announce_alert(
        &self,
        key: &'static str,
        state: &str,
        message: Option<&str>,
        priority: AccessibleAnnouncementPriority,
    ) -> bool {
        if self.announcer.borrow_mut().check_change(key, state, true)
            && let Some(msg) = message
            && !msg.trim().is_empty()
        {
            self.announce(msg, priority);
            return true;
        }
        false
    }

    /// Update the recorded state for `key` without speaking an announcement.
    pub fn record_announcement_state(&self, key: &'static str, state: &str) {
        self.announcer.borrow_mut().record(key, state);
    }

    /// Clear the recorded state for `key` so a reopened dialog announces fresh transitions.
    pub fn clear_announcement_state(&self, key: &'static str) {
        self.announcer.borrow_mut().clear(key);
    }

    /// Return whether `key` has recorded announcement state.
    #[cfg(test)]
    pub fn has_announcement_state(&self, key: &str) -> bool {
        self.announcer.borrow().has_key(key)
    }

    /// A handler that calls `f` with block `id` as it is at that time, unless
    /// it's gone.
    pub fn on_block<W>(
        self: &Rc<Self>,
        id: &str,
        f: impl Fn(&Rc<Self>, &BlockStatus) + 'static,
    ) -> impl Fn(&W) + 'static {
        let (ctx, id) = (self.clone(), id.to_owned());
        move |_| {
            if let Some(block) = ctx.store.block(&id) {
                f(&ctx, &block);
            }
        }
    }

    /// Run a daemon request on the background worker, refresh state, show any
    /// error as a toast, and run `on_done` on the GTK main thread.
    pub fn act<T: Send + 'static>(
        self: &Rc<Self>,
        op: impl FnOnce(&client::Client) -> client::Result<T> + Send + 'static,
        on_done: impl FnOnce(Option<T>) + 'static,
    ) {
        self.store.run_and_refresh(
            op,
            with!([ctx = self], move |r| match r {
                Ok(v) => on_done(Some(v)),
                Err(e) => {
                    ctx.toast_failure("", &e);
                    on_done(None);
                }
            }),
        );
    }

    /// Switch to a sidebar page by name.
    pub fn go(&self, page: &str) {
        if let Some(f) = self.nav.go_to.borrow().as_ref() {
            f(page);
        }
    }

    /// Name of the currently active sidebar page.
    pub fn current_page(&self) -> String {
        self.nav.current_page.borrow().clone()
    }

    /// Record the focus target to restore when the block editor closes.
    pub fn set_editor_return_target(&self, target: Option<EditorReturnTarget>) {
        *self.editor.return_target.borrow_mut() = target;
    }

    /// Take and clear the recorded editor return focus target.
    pub fn take_editor_return_target(&self) -> Option<EditorReturnTarget> {
        self.editor.return_target.borrow_mut().take()
    }

    /// Update the preferred block ID on the recorded editor return focus target.
    pub fn set_editor_return_block_id(&self, block_id: Option<String>) {
        let mut slot = self.editor.return_target.borrow_mut();
        match slot.as_mut() {
            Some(target) => target.block_id = block_id,
            None => {
                *slot = Some(EditorReturnTarget {
                    block_id,
                    row_index: 0,
                    trigger: None,
                });
            }
        }
    }

    /// Record the currently active editor page, its target, and a focus callback.
    pub fn set_active_editor(
        &self,
        page: &adw::NavigationPage,
        target: EditorTarget,
        focus: Rc<dyn Fn()>,
    ) {
        *self.editor.active.borrow_mut() = Some(ActiveEditor {
            page: page.clone(),
            target,
            focus,
        });
    }

    /// Return the target of the currently active editor page, if any.
    pub fn active_editor_target(&self) -> Option<EditorTarget> {
        self.editor
            .active
            .borrow()
            .as_ref()
            .map(|e| e.target.clone())
    }

    /// Returns true if an editor page is currently open on `blocks_nav`.
    pub fn has_active_editor(&self) -> bool {
        self.editor.active.borrow().is_some()
            || self
                .blocks_nav
                .visible_page()
                .and_then(|p| p.tag())
                .as_deref()
                != Some("list")
    }

    /// Switch to the Focus view and focus the currently active editor.
    pub fn focus_active_editor(&self) {
        let focus = self
            .editor
            .active
            .borrow()
            .as_ref()
            .map(|e| e.focus.clone());
        if self.current_page() != "focus" {
            self.go("focus");
        }
        if let Some(focus) = focus {
            focus();
        }
    }

    /// Register a dirty-state guard for an open editor page.
    pub fn register_editor_guard(
        &self,
        page: &adw::NavigationPage,
        is_dirty: Rc<dyn Fn() -> bool>,
        confirm_discard: ConfirmDiscardFn,
    ) {
        let mut guards = self.editor.guards.borrow_mut();
        guards.retain(|g| g.page != *page);
        guards.push(EditorGuard {
            page: page.clone(),
            is_dirty,
            confirm_discard,
        });
    }

    /// Returns true if any open editor page currently has unsaved changes.
    pub fn has_unsaved_editor_changes(&self) -> bool {
        let guards: Vec<_> = self
            .editor
            .guards
            .borrow()
            .iter()
            .map(|g| g.is_dirty.clone())
            .collect();
        guards.into_iter().any(|is_dirty| is_dirty())
    }

    /// If an open editor has unsaved changes, prompt to confirm discarding them
    /// before invoking `on_discard`; otherwise run `on_discard` immediately.
    pub fn confirm_discard_editor(&self, on_discard: DiscardAction) {
        let confirm = {
            let guards = self.editor.guards.borrow();
            guards
                .iter()
                .rev()
                .find(|g| (g.is_dirty)())
                .map(|g| g.confirm_discard.clone())
        };
        if let Some(confirm) = confirm {
            confirm(on_discard);
        } else {
            on_discard();
        }
    }

    /// Mark custom list `id` as refreshing; returns `false` if already in flight.
    pub fn begin_custom_list_refresh(&self, id: &str) -> bool {
        self.refreshing_custom_lists.begin(id)
    }

    /// Clear the in-flight refresh mark for custom list `id`.
    pub fn finish_custom_list_refresh(&self, id: &str) {
        self.refreshing_custom_lists.finish(id);
    }

    /// Returns `true` while custom list `id` has an in-flight URL refresh.
    pub fn is_custom_list_refreshing(&self, id: &str) -> bool {
        self.refreshing_custom_lists.is_refreshing(id)
    }

    /// Register the Freeze page callback that opens the skip-next-freeze
    /// confirmation dialog and handles cooldown display.
    pub fn set_skip_next_freeze(&self, handler: Rc<dyn Fn()>) {
        *self.skip_next_freeze.borrow_mut() = Some(handler);
    }

    /// Invoke the Freeze page skip-next-freeze confirmation and cooldown flow.
    pub fn skip_next_freeze(&self) {
        let handler = self.skip_next_freeze.borrow().clone();
        if let Some(f) = handler {
            f();
        }
    }

    /// Register the Freeze page callback that handles restoring a skipped freeze
    /// (with confirmation if restoring locks the screen immediately).
    pub fn set_resume_freeze_schedule(&self, handler: Rc<dyn Fn()>) {
        *self.resume_freeze_schedule.borrow_mut() = Some(handler);
    }

    /// Invoke the Freeze page restore-scheduled-freeze flow.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn resume_freeze_schedule(&self) {
        let handler = self.resume_freeze_schedule.borrow().clone();
        if let Some(f) = handler {
            f();
        }
    }

    /// Register the app-level callback that toggles the floating mini-timer window.
    pub fn set_toggle_mini_timer(&self, handler: Rc<dyn Fn()>) {
        *self.toggle_mini_timer.borrow_mut() = Some(handler);
    }

    /// Toggle the floating mini-timer window.
    pub fn toggle_mini_timer(&self) {
        let handler = self.toggle_mini_timer.borrow().clone();
        if let Some(f) = handler {
            f();
        }
    }

    /// Register the Settings page callback that selects a category tab by name.
    pub fn set_settings_tab(&self, handler: Rc<dyn Fn(&str)>) {
        *self.settings_tab.borrow_mut() = Some(handler);
    }

    /// Switch to the Settings page and open a specific category tab by name.
    pub fn go_settings_tab(&self, tab: &str) {
        self.go("settings");
        let handler = self.settings_tab.borrow().clone();
        if let Some(f) = handler {
            f(tab);
        }
    }
}
