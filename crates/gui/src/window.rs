//! Main window: sidebar navigation, pages, toasts and the offline screen.

mod banners;
mod ctx;
mod debug;
mod navigation;
mod offline;
pub mod size;

use crate::util::{spawn, vbox};
use gtk::AccessibleAnnouncementPriority;
use gtk::glib::Propagation;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
#[cfg(test)]
use deepwork_core::protocol::{StateRecoveryOutcome, StateRecoveryStatus};
#[cfg(test)]
use gtk::gio;

use crate::audio::AudioController;
use crate::coach::SemanticCoach;
use crate::dnd::DndController;
use crate::hotkeys::HotkeyController;
use crate::pages;
use crate::store::Store;

pub use ctx::{Ctx, EditorReturnTarget, EditorTarget};
pub use debug::{debug_run, save_shot};

#[cfg(test)]
use banners::{browser_policy_banner, state_recovery_banner, version_mismatch_banner};
#[cfg(test)]
use debug::{
    DEBUG_SHOT_DEADLINE, DebugShotAction, DebugShotProbe, DebugShotTarget, decide_debug_shot,
    parse_debug_pages, resolve_debug_shot_plan,
};
#[cfg(test)]
use navigation::{page_visible, resolve_page};
#[cfg(test)]
use offline::{PERMISSION_CMD, START_SERVICE, offline_presentation};

/// Build the main window. When `keep_running` is true, closing the window only
/// hides it (the app lives on in the tray).
#[cfg_attr(not(test), allow(dead_code))]
pub fn build(app: &adw::Application, store: Rc<Store>, keep_running: Rc<Cell<bool>>) -> Rc<Ctx> {
    let semantic = SemanticCoach::new(&store);
    build_with_controllers(
        app,
        store,
        HotkeyController::new(),
        DndController::new(),
        AudioController::new(),
        semantic,
        keep_running,
    )
}

/// Build the main window wired to the controllers that also work without it.
pub fn build_with_controllers(
    app: &adw::Application,
    store: Rc<Store>,
    hotkeys: Rc<HotkeyController>,
    dnd: Rc<DndController>,
    audio: Rc<AudioController>,
    semantic: Rc<SemanticCoach>,
    keep_running: Rc<Cell<bool>>,
) -> Rc<Ctx> {
    let (width, height) = size::first();
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("DeepWork")
        .default_width(width)
        .default_height(height)
        .width_request(320)
        .height_request(480)
        .build();
    crate::util::remove_window_shadow(&window);
    let toasts = adw::ToastOverlay::new();
    let breakpoints = build_breakpoints(&window);
    let ctx = Ctx::new(
        store.clone(),
        hotkeys,
        dnd,
        audio,
        semantic,
        window.clone(),
        toasts.clone(),
        breakpoints,
        navigation::NAV[0].name,
    );

    let (stack, content) = build_content_stack(&ctx);
    let nav = navigation::NavShell::build(&ctx, stack, content);
    navigation::register_actions(&ctx);

    let offline_view = offline::offline_page(&ctx);
    let top = build_top_stack(&nav.split, &offline_view.root);
    let shell_banners = banners::ShellBanners::new(&ctx);

    let column = vbox(0).build();
    append!(
        column; shell_banners.mismatch, shell_banners.recovery, shell_banners.browser_policy, top
    );
    top.set_vexpand(true);
    toasts.set_child(Some(&column));
    #[cfg(all(windows, target_arch = "aarch64"))]
    window.set_content(Some(&crate::platform::windows::gpu::warmed_up(&toasts)));
    #[cfg(not(all(windows, target_arch = "aarch64")))]
    window.set_content(Some(&toasts));

    let updater = ShellUpdater {
        ctx: ctx.clone(),
        top,
        nav,
        banners: shell_banners,
        offline: offline_view,
        was_online: Cell::new(None),
        last_offline_error: RefCell::new(None),
    };
    updater.update();
    store.subscribe_ui(move || updater.update());

    window.connect_visible_notify(with!([store], move |w| {
        store.set_ui_visible(w.is_visible());
    }));

    debug::debug_hooks(&ctx);
    connect_close_request(&ctx, keep_running);
    ctx
}

fn build_breakpoints(window: &adw::ApplicationWindow) -> (adw::Breakpoint, adw::Breakpoint) {
    let narrow = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 720sp").expect("condition"),
    );
    let compact = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 480sp").expect("condition"),
    );
    compact.connect_apply(with!([win_apply = window], move |_| win_apply
        .add_css_class("compact")));
    compact.connect_unapply(with!([win_unapply = window], move |_| win_unapply
        .remove_css_class("compact")));
    window.add_breakpoint(narrow.clone());
    window.add_breakpoint(compact.clone());
    (narrow, compact)
}

fn build_content_stack(ctx: &Rc<Ctx>) -> (gtk::Stack, adw::NavigationPage) {
    // Not homogeneous: the window's minimum size follows the visible page only.
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.add_named(&pages::dashboard::build(ctx), Some("focus"));
    stack.add_named(&pages::coach::build(ctx), Some("coach"));
    stack.add_named(&pages::freeze::build(ctx), Some("freeze"));
    stack.add_named(&pages::stats::build(ctx), Some("stats"));
    stack.add_named(&pages::settings::build(ctx), Some("settings"));
    let content = adw::NavigationPage::builder()
        .title("Focus")
        .child(&stack)
        .build();
    (stack, content)
}

fn build_top_stack(split: &adw::NavigationSplitView, offline_root: &gtk::Widget) -> gtk::Stack {
    let top = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    top.add_named(&offline::loading_page(), Some("loading"));
    top.add_named(split, Some("main"));
    top.add_named(offline_root, Some("offline"));
    top
}

struct ShellUpdater {
    ctx: Rc<Ctx>,
    top: gtk::Stack,
    nav: navigation::NavShell,
    banners: banners::ShellBanners,
    offline: offline::OfflinePage,
    was_online: Cell<Option<bool>>,
    last_offline_error: RefCell<Option<String>>,
}

impl ShellUpdater {
    fn update(&self) {
        if !self.ctx.store.loaded() {
            self.top.set_visible_child_name("loading");
            self.nav.set_service_connecting();
            return;
        }
        let online = self.ctx.store.online();
        let prev = self.was_online.replace(Some(online));
        let focus_in_offline =
            prev == Some(false) && online && crate::util::has_focus_within(&self.offline.root);
        self.top
            .set_visible_child_name(if online { "main" } else { "offline" });
        self.restore_connectivity_focus(online, prev, focus_in_offline);
        if online {
            self.update_online();
        } else {
            self.update_offline();
        }
    }

    fn restore_connectivity_focus(&self, online: bool, prev: Option<bool>, focus_in_offline: bool) {
        if !online && prev != Some(false) {
            self.offline.retry_btn.grab_focus();
        } else if focus_in_offline && let Some(row) = self.nav.list.selected_row() {
            row.grab_focus();
        }
    }

    fn update_online(&self) {
        self.last_offline_error.borrow_mut().take();
        self.offline.clear_retry_status();
        self.ctx.announce_change(
            "service",
            "online",
            Some("The DeepWork service is running."),
            AccessibleAnnouncementPriority::Medium,
        );
        let caps = self.ctx.store.capabilities();
        let status = self.ctx.store.status().unwrap();
        self.nav.sync_visibility(&self.ctx, &caps, &status);
        let banner_fallbacks = self.nav.focus_fallbacks();
        let banner_refs: Vec<&gtk::Widget> = banner_fallbacks.iter().collect();
        self.banners.update_online(&self.ctx, &status, &banner_refs);
        self.nav.set_service_online(&status);
    }

    fn update_offline(&self) {
        self.banners
            .hide_online_banners(&widgets![self.offline.retry_btn]);
        let err = self.ctx.store.error();
        log_offline_error(err.as_ref(), &self.last_offline_error);
        let presentation = offline::offline_presentation(err.as_ref());
        self.offline.apply(&presentation);
        self.nav.set_service_offline(presentation.sidebar_label);
        self.ctx.announce_alert(
            "service",
            presentation.alert_state,
            Some(presentation.alert_message),
            AccessibleAnnouncementPriority::High,
        );
    }
}

fn log_offline_error(error: Option<&ClientError>, last_offline_error: &RefCell<Option<String>>) {
    let Some(err) = error.filter(|e| !matches!(e, ClientError::Refused { .. })) else {
        last_offline_error.borrow_mut().take();
        return;
    };
    let detail = err.to_string();
    let mut last = last_offline_error.borrow_mut();
    if last.as_deref() != Some(detail.as_str()) {
        eprintln!("deepwork: service offline: {detail}");
        *last = Some(detail);
    }
}

fn connect_close_request(ctx: &Rc<Ctx>, keep_running: Rc<Cell<bool>>) {
    let allow_close = Rc::new(Cell::new(false));
    ctx.window.connect_close_request(with!([ctx], move |w| {
        if keep_running.get() || ctx.store.mini_timer_visible() {
            w.set_visible(false);
            Propagation::Stop
        } else if allow_close.get() {
            Propagation::Proceed
        } else if ctx.has_unsaved_editor_changes() {
            spawn(with!([ctx, w, allow_close], async move {
                if ctx.may_discard_edits().await {
                    allow_close.set(true);
                    w.close();
                }
            }));
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    }));
}

#[cfg(test)]
pub(crate) mod tests;
