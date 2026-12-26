//! A small floating window with the time left, and how the Focus Coach session
//! is going.
//!
//! On Windows it stays above other windows. Linux desktops with Wayland don't
//! let apps do that. It keeps the app running, also on GNOME, which has no tray
//! icons.

mod state;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client, ClientError};
use gtk::{AccessibleAnnouncementPriority as Priority, Align, glib};

use crate::a11y;
use crate::announce::{Announcer, announce_widget};
use crate::dialogs;
use crate::platform::Action;
use crate::platform::tray_menu::needs_confirmation;
use crate::prefs;
use crate::store::Store;
use crate::util::{
    dot, hbox, icon_button_labeled, pill, remove_window_shadow, set_control_name, spawn,
    start_label, text_button, vbox, wrap_box,
};
use state::{Button, State, View};

const TITLE: &str = "DeepWork Mini Timer";
const ANNOUNCE_KEY: &str = "mini_timer_phase";

pub struct MiniTimerCallbacks {
    pub on_action: Rc<dyn Fn(Action)>,
    pub on_error: Rc<dyn Fn(&ClientError)>,
    pub on_closed: Rc<dyn Fn()>,
}

pub struct MiniTimer {
    window: adw::Window,
    store: Rc<Store>,
    dot: gtk::Box,
    title: gtk::Label,
    others: gtk::Label,
    phase: gtk::Label,
    countdown: gtk::Label,
    break_button: gtk::Button,
    add_button: gtk::Button,
    stop_button: gtk::Button,
    /// The Focus Coach session, below a block.
    coach: gtk::Box,
    coach_phase: gtk::Label,
    coach_goal: gtk::Label,
    view: RefCell<View>,
    announcer: RefCell<Announcer>,
    on: MiniTimerCallbacks,
}

impl MiniTimer {
    pub fn new(app: &adw::Application, store: Rc<Store>, on: MiniTimerCallbacks) -> Rc<Self> {
        let window = adw::Window::builder()
            .application(app)
            .title(TITLE)
            .default_width(260)
            .default_height(1)
            // Libadwaita windows are at least 360×200 otherwise.
            .width_request(160)
            .height_request(1)
            .build();
        window.add_css_class("mini-timer-window");
        remove_window_shadow(&window);
        let button = |icon, name, text, class| {
            let button = icon_button_labeled(icon, text, text);
            button.add_css_class(class);
            set_control_name(&button, name);
            button
        };

        // The upper row moves the window. Large text wraps.
        let dot = dot("blue");
        dot.set_accessible_role(gtk::AccessibleRole::Presentation);
        a11y::hide_from_screen_reader(&dot);
        let title = start_label("")
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["mini-timer-title"])
            .build();
        let others = pill("", "numeric");
        others.add_css_class("mini-timer-overflow");
        let phase = pill("", "");
        let heading = hbox(6).valign(Align::Center).build();
        append!(heading; dot, title, others);
        let heading_box = wrap_box(6, 4).hexpand(true).valign(Align::Center).build();
        append!(heading_box; heading, phase);
        let (small, open) = ("mini-timer-icon-btn", "view-fullscreen-symbolic");
        let open = button(open, "mini-timer-restore", "Open DeepWork", small);
        a11y::set_label(&open, "Restore main window");
        let close = button(
            "window-close-symbolic",
            "mini-timer-close",
            "Hide mini-timer",
            small,
        );
        let header = hbox(4)
            .margin_top(6)
            .margin_bottom(2)
            .margin_start(12)
            .margin_end(6);
        let header = header.css_classes(["mini-timer-header"]).build();
        append!(header; heading_box, open, close);

        let countdown = start_label("").hexpand(true).valign(Align::Center);
        let countdown = countdown
            .css_classes(["mini-timer-clock", "numeric"])
            .build();
        a11y::set_labelled_by(&countdown, &[title.upcast_ref(), phase.upcast_ref()]);
        let status = a11y::status_region(0, "Timer status");
        status.set_valign(Align::Center);
        status.append(&countdown);
        let action = "mini-timer-action";
        let break_button = button("", "mini-timer-break", "", action);
        let add_button = text_button("+15m", &["flat", action]);
        set_control_name(&add_button, "mini-timer-add-time");
        let stop_button = button("", "mini-timer-stop", "", action);
        let controls = wrap_box(2, 4)
            .align(1.0)
            .hexpand(true)
            .valign(Align::Center)
            .build();
        append!(controls; break_button, add_button, stop_button);
        let body = wrap_box(8, 6)
            .margin_top(2)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(8);
        let body = body.build();
        append!(body; status, controls);
        let coach = hbox(6)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        let coach_phase = pill("", "");
        let coach_goal = start_label("")
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["mini-timer-goal"])
            .build();
        append!(coach; coach_phase, coach_goal);
        let root = vbox(0).build();
        append!(root; gtk::WindowHandle::builder().child(&header).build(), body, coach);
        window.set_content(Some(&root));

        let mini = Rc::new(Self {
            window,
            store: store.clone(),
            dot,
            title,
            others,
            phase,
            countdown,
            break_button,
            add_button,
            stop_button,
            coach,
            coach_phase,
            coach_goal,
            view: RefCell::new(View::new(None, 0.0)),
            announcer: RefCell::new(Announcer::new()),
            on,
        });
        let press = |button: &gtk::Button, wanted: fn(&View) -> &Option<Button>| {
            button.connect_clicked(weak!([mini], |button| {
                let wanted = wanted(&mini.view.borrow()).clone();
                if let Some(wanted) = wanted {
                    mini.run(button, wanted.action);
                }
            }));
        };
        press(&mini.break_button, |view| &view.break_button);
        press(&mini.add_button, |view| &view.add_button);
        press(&mini.stop_button, |view| &view.stop_button);
        open.connect_clicked(weak!([mini], |_| (mini.on.on_action)(Action::Open(Some(
            "focus"
        )))));
        close.connect_clicked(weak!([mini], |_| mini.close()));
        let close = weak!([mini], || mini.close());
        mini.window.connect_close_request(move |_| {
            close();
            glib::Propagation::Stop
        });
        mini.window.connect_map(weak!([mini], |_| {
            #[cfg(windows)]
            keep_above();
            mini.announce(&mini.view.borrow());
        }));
        mini.refresh();
        // The time also goes on while the main window is hidden.
        store.subscribe(weak!([mini], || mini.on_store_update()));
        mini
    }

    /// Shows the window. `persist` saves that as the user's choice.
    pub fn show(&self, persist: bool) {
        if persist {
            prefs::save_mini_timer_enabled(true);
        }
        self.refresh();
        self.window.present();
        self.store.set_mini_timer_visible(true);
        self.announce(&self.view.borrow());
        #[cfg(windows)]
        glib::idle_add_local_once(keep_above);
    }

    pub fn hide(&self, persist: bool) {
        if persist {
            prefs::save_mini_timer_enabled(false);
        }
        self.window.set_visible(false);
        self.store.set_mini_timer_visible(false);
    }

    pub fn toggle(&self) {
        if self.is_visible() {
            self.hide(true);
        } else {
            self.show(true);
        }
    }

    fn is_visible(&self) -> bool {
        self.window.get_visible()
    }

    pub fn window(&self) -> &adw::Window {
        &self.window
    }

    fn close(&self) {
        self.hide(true);
        (self.on.on_closed)();
    }

    fn on_store_update(&self) {
        let was_active = self.view.borrow().is_active();
        let view = View::new(self.store.status().as_deref(), deepwork_core::now());
        if self.is_visible() {
            self.apply(view);
        } else if view.is_active() && !was_active && prefs::load_mini_timer_auto_show() {
            self.show(false);
        } else {
            self.view.replace(view);
        }
    }

    fn refresh(&self) {
        self.apply(View::new(
            self.store.status().as_deref(),
            deepwork_core::now(),
        ));
    }

    fn apply(&self, view: View) {
        self.title.set_label(&view.title);
        self.title.set_tooltip_text(Some(&view.title));
        a11y::set_label(&self.title, &view.title);
        self.countdown.set_label(&view.countdown);
        self.dot
            .set_css_classes(&["dot", view.color.as_deref().unwrap_or("")]);
        self.dot.set_visible(view.color.is_some());
        self.phase.set_label(&view.phase);
        self.phase
            .set_css_classes(&["pill-label", "mini-timer-pill", view.class]);
        self.others.set_visible(!view.others.is_empty());
        self.others.set_label(&format!("+{}", view.others.len()));
        let others = match view.others.len() {
            1 => "1 other active block:".to_string(),
            n => format!("{n} other active blocks:"),
        };
        let others = format!("{others}\n{}", view.others.join("\n"));
        self.others.set_tooltip_text(Some(&others));
        a11y::set_label(&self.others, &others.replace('\n', "; "));
        for (widget, button) in [
            (&self.break_button, &view.break_button),
            (&self.add_button, &view.add_button),
            (&self.stop_button, &view.stop_button),
        ] {
            widget.set_visible(button.is_some());
            let Some(button) = button else { continue };
            match button.action {
                Action::EndBreak(_) => widget.set_label("End"),
                Action::AddTime(..) => {}
                _ => widget.set_icon_name(button.icon),
            }
            widget.set_tooltip_text(Some(&button.tooltip));
            a11y::set_label(widget, &button.name);
            if matches!(button.action, Action::Stop(_) | Action::StopCoach) {
                widget.add_css_class("error");
            } else {
                widget.remove_css_class("error");
            }
        }
        // Without a block, the session has the rows above to itself.
        let coach = view.coach.as_ref().filter(|_| view.state == State::Active);
        self.coach.set_visible(coach.is_some());
        if let Some(coach) = coach {
            self.coach_phase.set_label(coach.phase);
            self.coach_phase
                .set_css_classes(&["pill-label", "mini-timer-pill", coach.class]);
            self.coach_goal.set_label(&coach.goal);
            self.coach_goal.set_tooltip_text(Some(&coach.goal));
        }
        self.announce(&view);
        self.view.replace(view);
    }

    /// Says what has changed, unless the main window is there to do that.
    fn announce(&self, view: &View) {
        let (text, is_urgent) = view.announcement();
        let is_offline = view.state == State::Offline;
        if self.store.ui_visible() {
            self.announcer.borrow_mut().record(ANNOUNCE_KEY, &text);
        } else if self.is_visible()
            && (self.window.is_mapped() || !is_offline)
            && self
                .announcer
                .borrow_mut()
                .check_change(ANNOUNCE_KEY, &text, is_offline)
        {
            let priority = if is_urgent {
                Priority::High
            } else {
                Priority::Medium
            };
            announce_widget(&self.window, &text, priority);
        }
    }

    fn run(&self, button: &gtk::Button, action: Action) {
        match action {
            Action::EndBreak(id) => self.request(button, move |c| c.end_break(&id)),
            Action::AddTime(id, minutes) => {
                let Some(block) = self.store.block(&id) else {
                    return;
                };
                if needs_confirmation(&block) {
                    return (self.on.on_action)(Action::AddTime(id, minutes));
                }
                let minutes = dialogs::effective_minutes(&block, minutes);
                self.request(button, move |c| c.start_block(&id, minutes, None));
            }
            action => (self.on.on_action)(action),
        }
    }

    /// Sends a request. `button` can be pressed again once it's answered.
    fn request(
        &self,
        button: &gtk::Button,
        op: impl FnOnce(&Client) -> client::Result<()> + Send + 'static,
    ) {
        button.set_sensitive(false);
        let result = self.store.run(op);
        spawn(with!([button, on_error = self.on.on_error], async move {
            let result = result.await;
            button.set_sensitive(true);
            if let Err(e) = result {
                on_error(&e);
            }
        }));
    }
}

#[cfg(windows)]
fn keep_above() {
    let _ = crate::platform::windows::set_window_topmost_by_title(TITLE, true);
}

#[cfg(test)]
mod tests;
