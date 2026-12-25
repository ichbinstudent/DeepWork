//! Dedicated compact floating mini-timer window.
//!
//! On Windows, the realized window is pinned above normal windows via Win32
//! `SetWindowPos` (`HWND_TOPMOST`). On Linux, always-on-top is best-effort
//! because Wayland compositors restrict client-initiated pinning; the window
//! still runs as a compact utility window registered with `adw::Application` so
//! it keeps the app alive even on stock GNOME without AppIndicator.

mod state;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use gtk::glib;

use crate::a11y;
use crate::announce::{Announcer, announce_widget};
use crate::block_actions::UnlockActionState;
use crate::dialogs;
use crate::platform::tray_menu::needs_confirmation;
use crate::prefs;
use crate::store::Store;
use crate::util::{icon_button_labeled, set_control_name, text_button_labeled};

pub use state::{
    MiniTimerBreakControl, MiniTimerPhase, MiniTimerState, MiniTimerStopControl,
    derive_mini_timer_state, mini_timer_announcement, should_auto_show,
};

pub const MINI_TIMER_TITLE: &str = "DeepWork Mini Timer";
const DEFAULT_WIDTH: i32 = 260;
const MIN_WIDTH: i32 = 160;
const QUICK_ADD_MINUTES: u32 = 15;
const PHASE_ANNOUNCE_KEY: &str = "mini_timer_phase";

/// App-level callbacks used by the mini-timer for dialog-gated or window actions.
#[derive(Clone)]
pub struct MiniTimerCallbacks {
    pub on_restore: Rc<dyn Fn()>,
    pub on_take_break: Rc<dyn Fn(String)>,
    pub on_add_time_confirm: Rc<dyn Fn(String, u32)>,
    pub on_stop: Rc<dyn Fn(String)>,
    pub on_unlock: Rc<dyn Fn(String)>,
    pub on_error: Rc<dyn Fn(&ClientError)>,
    pub on_closed: Rc<dyn Fn()>,
}

/// Compact floating mini-timer window registered alongside the main window.
pub struct MiniTimer {
    window: adw::Window,
    store: Rc<Store>,
    dot: gtk::Box,
    dot_color: RefCell<Option<String>>,
    title_label: gtk::Label,
    overflow_badge: gtk::Label,
    phase_pill: gtk::Label,
    phase_css: RefCell<&'static str>,
    countdown_label: gtk::Label,
    restore_btn: gtk::Button,
    close_btn: gtk::Button,
    break_btn: gtk::Button,
    add_time_btn: gtk::Button,
    stop_btn: gtk::Button,
    current_state: RefCell<MiniTimerState>,
    announcer: RefCell<Announcer>,
    was_active: Cell<bool>,
}

impl MiniTimer {
    pub fn new(
        app: &adw::Application,
        store: Rc<Store>,
        callbacks: MiniTimerCallbacks,
    ) -> Rc<Self> {
        let window = adw::Window::builder()
            .application(app)
            .title(MINI_TIMER_TITLE)
            .default_width(DEFAULT_WIDTH)
            .default_height(1)
            // Libadwaita windows are at least 360×200 otherwise.
            .width_request(MIN_WIDTH)
            .height_request(1)
            .build();
        crate::util::remove_window_shadow(&window);
        window.add_css_class("mini-timer-window");

        // Compact draggable titlebar with dot + title + phase pill on the left,
        // and Restore + Close buttons on the right.
        let dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .visible(false)
            .build();
        dot.add_css_class("dot");
        a11y::hide_from_screen_reader(&dot);

        let title_label = gtk::Label::builder()
            .label("DeepWork")
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .tooltip_text("DeepWork")
            .build();
        title_label.add_css_class("mini-timer-title");
        a11y::set_label(&title_label, "DeepWork");

        let overflow_badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        overflow_badge.add_css_class("pill-label");
        overflow_badge.add_css_class("mini-timer-overflow");
        overflow_badge.add_css_class("numeric");

        let phase_pill = gtk::Label::builder()
            .label("Idle")
            .valign(gtk::Align::Center)
            .build();
        phase_pill.add_css_class("pill-label");
        phase_pill.add_css_class("mini-timer-pill");

        let title_group = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        title_group.append(&dot);
        title_group.append(&title_label);
        title_group.append(&overflow_badge);

        let title_box = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(4)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        title_box.append(&title_group);
        title_box.append(&phase_pill);

        let restore_btn = icon_button_labeled(
            "view-fullscreen-symbolic",
            "Open DeepWork",
            "Restore main window",
        );
        restore_btn.add_css_class("mini-timer-icon-btn");
        restore_btn.set_valign(gtk::Align::Center);
        set_control_name(&restore_btn, "mini-timer-restore");

        let close_btn = icon_button_labeled(
            "window-close-symbolic",
            "Hide mini-timer",
            "Hide mini-timer",
        );
        close_btn.add_css_class("mini-timer-icon-btn");
        close_btn.set_valign(gtk::Align::Center);
        set_control_name(&close_btn, "mini-timer-close");

        let header_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(2)
            .margin_start(12)
            .margin_end(6)
            .build();
        header_row.add_css_class("mini-timer-header");
        header_row.append(&title_box);
        header_row.append(&restore_btn);
        header_row.append(&close_btn);

        let header = gtk::WindowHandle::new();
        header.set_child(Some(&header_row));

        // Compact body: live countdown on the left, quick session controls on the right.
        let countdown_label = gtk::Label::builder()
            .label("Ready")
            .xalign(0.0)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        countdown_label.add_css_class("mini-timer-clock");
        countdown_label.add_css_class("numeric");
        a11y::set_labelled_by(
            &countdown_label,
            &[title_label.upcast_ref(), phase_pill.upcast_ref()],
        );

        let countdown_status = a11y::status_region(0, "Timer status");
        countdown_status.set_valign(gtk::Align::Center);
        countdown_status.append(&countdown_label);

        let break_btn = icon_button_labeled("dw-coffee-symbolic", "Take a break", "Take a break");
        break_btn.add_css_class("mini-timer-action");
        break_btn.set_visible(false);
        set_control_name(&break_btn, "mini-timer-break");

        let add_time_btn =
            text_button_labeled("+15m", &["flat", "mini-timer-action"], "Add 15 minutes");
        add_time_btn.set_tooltip_text(Some("Add 15 minutes"));
        add_time_btn.set_visible(false);
        set_control_name(&add_time_btn, "mini-timer-add-time");

        let stop_btn =
            icon_button_labeled("media-playback-stop-symbolic", "Stop block", "Stop block");
        stop_btn.add_css_class("mini-timer-action");
        stop_btn.set_visible(false);
        set_control_name(&stop_btn, "mini-timer-stop");

        let controls = adw::WrapBox::builder()
            .child_spacing(2)
            .line_spacing(4)
            .align(1.0)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        controls.append(&break_btn);
        controls.append(&add_time_btn);
        controls.append(&stop_btn);

        let body = adw::WrapBox::builder()
            .child_spacing(8)
            .line_spacing(6)
            .margin_top(2)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(8)
            .build();
        body.append(&countdown_status);
        body.append(&controls);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();
        root.append(&header);
        root.append(&body);
        window.set_content(Some(&root));

        let initial_state =
            derive_mini_timer_state(store.status().as_deref(), deepwork_core::now());
        let mini = Rc::new(Self {
            window,
            store: store.clone(),
            dot,
            dot_color: RefCell::new(None),
            title_label,
            overflow_badge,
            phase_pill,
            phase_css: RefCell::new(""),
            countdown_label,
            restore_btn,
            close_btn,
            break_btn,
            add_time_btn,
            stop_btn,
            current_state: RefCell::new(initial_state),
            announcer: RefCell::new(Announcer::new()),
            was_active: Cell::new(false),
        });

        mini.wire_signals(callbacks);
        mini.refresh();

        // Subscribe via Store::subscribe so the countdown keeps ticking every
        // second even while the main window is hidden.
        let weak = Rc::downgrade(&mini);
        store.subscribe(move || {
            if let Some(mini) = weak.upgrade() {
                mini.on_store_update();
            }
        });

        mini
    }

    fn wire_signals(self: &Rc<Self>, callbacks: MiniTimerCallbacks) {
        self.restore_btn
            .connect_clicked(with!([on_restore = callbacks.on_restore], move |_| {
                on_restore()
            }));
        {
            let mini = Rc::downgrade(self);
            self.close_btn
                .connect_clicked(with!([on_closed = callbacks.on_closed], move |_| {
                    if let Some(mini) = mini.upgrade() {
                        mini.hide_by_user(&on_closed);
                    }
                }));
        }
        {
            let mini = Rc::downgrade(self);
            self.window.connect_close_request(with!(
                [on_closed = callbacks.on_closed],
                move |_| {
                    if let Some(mini) = mini.upgrade() {
                        mini.hide_by_user(&on_closed);
                    }
                    glib::Propagation::Stop
                }
            ));
        }
        {
            let mini = Rc::downgrade(self);
            self.break_btn.connect_clicked(with!(
                [
                    on_take_break = callbacks.on_take_break,
                    on_error = callbacks.on_error
                ],
                move |btn| {
                    let Some(mini) = mini.upgrade() else { return };
                    mini.handle_break_click(btn, &on_take_break, &on_error);
                }
            ));
        }
        {
            let mini = Rc::downgrade(self);
            self.add_time_btn.connect_clicked(with!(
                [
                    on_add_time_confirm = callbacks.on_add_time_confirm,
                    on_error = callbacks.on_error
                ],
                move |btn| {
                    let Some(mini) = mini.upgrade() else { return };
                    mini.handle_add_time_click(btn, &on_add_time_confirm, &on_error);
                }
            ));
        }
        {
            let mini = Rc::downgrade(self);
            self.stop_btn.connect_clicked(with!(
                [on_stop = callbacks.on_stop, on_unlock = callbacks.on_unlock],
                move |_| {
                    let Some(mini) = mini.upgrade() else { return };
                    mini.handle_stop_click(&on_stop, &on_unlock);
                }
            ));
        }
        {
            let mini = Rc::downgrade(self);
            self.window.connect_map(move |_| {
                #[cfg(windows)]
                pin_windows_topmost();
                if let Some(mini) = mini.upgrade() {
                    mini.sync_announcement(&mini.current_state.borrow());
                }
            });
        }
    }

    /// Show the mini-timer window and persist `mini_timer_enabled = true`.
    pub fn show(&self, persist: bool) {
        if persist {
            prefs::save_mini_timer_enabled(true);
        }
        self.refresh();
        self.window.present();
        self.store.set_mini_timer_visible(true);
        self.sync_announcement(&self.current_state.borrow());
        #[cfg(windows)]
        {
            glib::idle_add_local_once(|| {
                pin_windows_topmost();
            });
        }
    }

    /// Hide the mini-timer window and optionally persist `mini_timer_enabled = false`.
    pub fn hide(&self, persist: bool) {
        if persist {
            prefs::save_mini_timer_enabled(false);
        }
        self.window.set_visible(false);
        self.store.set_mini_timer_visible(false);
    }

    /// Toggle visibility from a user click (Focus header bar or tray menu).
    pub fn toggle(&self) {
        if self.is_visible() {
            self.hide(true);
        } else {
            self.show(true);
        }
    }

    /// Whether the mini-timer window is currently visible.
    pub fn is_visible(&self) -> bool {
        self.window.get_visible()
    }

    /// Access the underlying GTK/libadwaita window (used for tests and debug screenshots).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn window(&self) -> &adw::Window {
        &self.window
    }

    fn hide_by_user(&self, on_closed: &Rc<dyn Fn()>) {
        self.hide(true);
        on_closed();
    }

    fn on_store_update(&self) {
        let status = self.store.status();
        let next = derive_mini_timer_state(status.as_deref(), deepwork_core::now());
        let was_active = self.was_active.replace(next.is_active);
        if should_auto_show(
            prefs::load_mini_timer_auto_show(),
            was_active,
            next.is_active,
        ) && !self.is_visible()
        {
            self.apply_state(next);
            self.show(false);
            return;
        }
        if self.is_visible() {
            self.apply_state(next);
        } else {
            *self.current_state.borrow_mut() = next;
        }
    }

    pub fn refresh(&self) {
        let status = self.store.status();
        let next = derive_mini_timer_state(status.as_deref(), deepwork_core::now());
        self.was_active.set(next.is_active);
        self.apply_state(next);
    }

    fn apply_state(&self, state: MiniTimerState) {
        self.title_label.set_label(&state.title);
        self.title_label.set_tooltip_text(Some(&state.title));
        a11y::set_label(&self.title_label, &state.title);
        self.countdown_label.set_label(&state.countdown);

        if let Some(ref color) = state.dot_color {
            let mut prev = self.dot_color.borrow_mut();
            if prev.as_deref() != Some(color.as_str()) {
                if let Some(old) = prev.take() {
                    self.dot.remove_css_class(&old);
                }
                self.dot.add_css_class(color);
                *prev = Some(color.clone());
            }
            self.dot.set_visible(true);
        } else {
            self.dot.set_visible(false);
        }

        self.phase_pill.set_label(&state.phase_label);
        {
            let mut prev_css = self.phase_css.borrow_mut();
            if *prev_css != state.phase_css_class {
                if !prev_css.is_empty() {
                    self.phase_pill.remove_css_class(&prev_css);
                }
                if !state.phase_css_class.is_empty() {
                    self.phase_pill.add_css_class(state.phase_css_class);
                }
                *prev_css = state.phase_css_class;
            }
        }

        if state.overflow_count > 0 {
            let badge_text = format!("+{}", state.overflow_count);
            self.overflow_badge.set_label(&badge_text);
            self.overflow_badge
                .set_tooltip_text(state.overflow_tooltip.as_deref());
            let a11y_text = state
                .overflow_tooltip
                .as_deref()
                .map(|tip| tip.replace('\n', "; "))
                .unwrap_or(badge_text);
            a11y::set_label(&self.overflow_badge, &a11y_text);
            self.overflow_badge.set_visible(true);
        } else {
            self.overflow_badge.set_visible(false);
            self.overflow_badge.set_tooltip_text(None);
        }

        let is_multi = state.overflow_count > 0;
        self.apply_break_control(&state.break_control, is_multi);
        self.apply_add_time_control(&state);
        self.apply_stop_control(&state.stop_control, is_multi);

        self.sync_announcement(&state);
        *self.current_state.borrow_mut() = state;
    }

    fn sync_announcement(&self, state: &MiniTimerState) {
        let announcement = mini_timer_announcement(state);
        if self.store.ui_visible() {
            self.announcer
                .borrow_mut()
                .record(PHASE_ANNOUNCE_KEY, &announcement.key);
            return;
        }
        if !self.is_visible() {
            return;
        }
        let announce_initial = state.phase == MiniTimerPhase::Offline;
        if announce_initial && !self.window.is_mapped() {
            return;
        }
        if self.announcer.borrow_mut().check_change(
            PHASE_ANNOUNCE_KEY,
            &announcement.key,
            announce_initial,
        ) {
            let priority = if announcement.urgent {
                gtk::AccessibleAnnouncementPriority::High
            } else {
                gtk::AccessibleAnnouncementPriority::Medium
            };
            announce_widget(&self.window, &announcement.message, priority);
        }
    }

    fn apply_break_control(&self, control: &MiniTimerBreakControl, is_multi: bool) {
        match control {
            MiniTimerBreakControl::None => {
                self.break_btn.set_visible(false);
            }
            MiniTimerBreakControl::EndBreak { block_name, .. } => {
                self.break_btn.set_icon_name("");
                self.break_btn.set_label("End");
                let tip = if is_multi {
                    format!("End break for {block_name}")
                } else {
                    "End break".into()
                };
                self.break_btn.set_tooltip_text(Some(&tip));
                a11y::set_label(&self.break_btn, &format!("End break for {block_name}"));
                self.break_btn.set_visible(true);
            }
            MiniTimerBreakControl::TakeBreak {
                block_name,
                tooltip,
                ..
            } => {
                self.break_btn.set_icon_name("dw-coffee-symbolic");
                self.break_btn.set_tooltip_text(Some(tooltip));
                a11y::set_label(&self.break_btn, &format!("Take a break from {block_name}"));
                self.break_btn.set_visible(true);
            }
            MiniTimerBreakControl::Cooldown {
                block_name,
                tooltip,
                ..
            } => {
                self.break_btn.set_icon_name("dw-coffee-symbolic");
                self.break_btn.set_tooltip_text(Some(tooltip));
                a11y::set_label(&self.break_btn, &format!("Break cooldown for {block_name}"));
                self.break_btn.set_visible(true);
            }
        }
    }

    fn apply_add_time_control(&self, state: &MiniTimerState) {
        self.add_time_btn.set_visible(state.can_add_time);
        if state.can_add_time {
            let target_name = state.primary_block_name.as_deref().unwrap_or(&state.title);
            let tip = if state.add_time_needs_confirm {
                format!("Add 15 minutes to {target_name}…")
            } else {
                format!("Add 15 minutes to {target_name}")
            };
            self.add_time_btn.set_tooltip_text(Some(&tip));
            a11y::set_label(
                &self.add_time_btn,
                &format!("Add 15 minutes to {target_name}"),
            );
        }
    }

    fn apply_stop_control(&self, control: &MiniTimerStopControl, is_multi: bool) {
        match control {
            MiniTimerStopControl::None => {
                self.stop_btn.set_visible(false);
            }
            MiniTimerStopControl::Stop {
                block_name,
                undo_grace,
                ..
            } => {
                self.stop_btn.set_icon_name("media-playback-stop-symbolic");
                self.stop_btn.add_css_class("error");
                let action = if *undo_grace {
                    "Undo start"
                } else {
                    "Stop block"
                };
                let tip = if is_multi {
                    if *undo_grace {
                        format!("Undo start {block_name}")
                    } else {
                        format!("Stop {block_name}")
                    }
                } else {
                    action.into()
                };
                self.stop_btn.set_tooltip_text(Some(&tip));
                a11y::set_label(&self.stop_btn, &format!("{action} {block_name}"));
                self.stop_btn.set_visible(true);
            }
            MiniTimerStopControl::Unlock {
                block_name, state, ..
            } => {
                self.stop_btn.set_icon_name("changes-prevent-symbolic");
                self.stop_btn.remove_css_class("error");
                let action = match state {
                    UnlockActionState::CooldownClaim => "Confirm unlock",
                    UnlockActionState::CooldownPending => "Cooldown pending",
                    UnlockActionState::Ready => "Unlock block",
                };
                let tip = if is_multi {
                    match state {
                        UnlockActionState::CooldownClaim => {
                            format!("Confirm unlock for {block_name}")
                        }
                        UnlockActionState::CooldownPending => {
                            format!("Cooldown pending for {block_name}")
                        }
                        UnlockActionState::Ready => format!("Unlock {block_name}"),
                    }
                } else {
                    action.into()
                };
                self.stop_btn.set_tooltip_text(Some(&tip));
                a11y::set_label(&self.stop_btn, &format!("{action} for {block_name}"));
                self.stop_btn.set_visible(true);
            }
            MiniTimerStopControl::Locked { block_name, .. } => {
                self.stop_btn.set_icon_name("changes-prevent-symbolic");
                self.stop_btn.remove_css_class("error");
                let tip = if is_multi {
                    format!("{block_name} is locked")
                } else {
                    "Locked".into()
                };
                self.stop_btn.set_tooltip_text(Some(&tip));
                a11y::set_label(&self.stop_btn, &format!("{block_name} is locked"));
                self.stop_btn.set_visible(true);
            }
        }
    }

    fn handle_break_click(
        &self,
        btn: &gtk::Button,
        on_take_break: &Rc<dyn Fn(String)>,
        on_error: &Rc<dyn Fn(&ClientError)>,
    ) {
        let control = self.current_state.borrow().break_control.clone();
        match control {
            MiniTimerBreakControl::EndBreak { block_id, .. } => {
                btn.set_sensitive(false);
                let btn = btn.clone();
                let on_error = on_error.clone();
                self.store.run_and_refresh(
                    move |c| c.end_break(&block_id),
                    move |res| {
                        btn.set_sensitive(true);
                        if let Err(err) = res {
                            on_error(&err);
                        }
                    },
                );
            }
            MiniTimerBreakControl::TakeBreak { block_id, .. }
            | MiniTimerBreakControl::Cooldown { block_id, .. } => {
                on_take_break(block_id);
            }
            MiniTimerBreakControl::None => {}
        }
    }

    fn handle_add_time_click(
        &self,
        btn: &gtk::Button,
        on_add_time_confirm: &Rc<dyn Fn(String, u32)>,
        on_error: &Rc<dyn Fn(&ClientError)>,
    ) {
        let Some(block_id) = self.current_state.borrow().primary_block_id.clone() else {
            return;
        };
        let Some(block) = self.store.block(&block_id) else {
            return;
        };
        if needs_confirmation(&block) {
            on_add_time_confirm(block_id, QUICK_ADD_MINUTES);
            return;
        }
        let minutes = dialogs::effective_minutes(&block, QUICK_ADD_MINUTES);
        btn.set_sensitive(false);
        let btn = btn.clone();
        let on_error = on_error.clone();
        self.store.run_and_refresh(
            move |c| c.start_block(&block_id, minutes, None),
            move |res| {
                btn.set_sensitive(true);
                if let Err(err) = res {
                    on_error(&err);
                }
            },
        );
    }

    fn handle_stop_click(&self, on_stop: &Rc<dyn Fn(String)>, on_unlock: &Rc<dyn Fn(String)>) {
        let control = self.current_state.borrow().stop_control.clone();
        match control {
            MiniTimerStopControl::Stop { block_id, .. } => on_stop(block_id),
            MiniTimerStopControl::Unlock { block_id, .. }
            | MiniTimerStopControl::Locked { block_id, .. } => on_unlock(block_id),
            MiniTimerStopControl::None => {}
        }
    }
}

#[cfg(windows)]
fn pin_windows_topmost() {
    let _ = crate::platform::windows::set_window_topmost_by_title(MINI_TIMER_TITLE, true);
}

#[cfg(test)]
mod tests;
