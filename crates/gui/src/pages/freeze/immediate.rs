//! Immediate-freeze controls, calendar popover handling, and confirmation dialog.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::MAX_FREEZE_MINUTES;
use deepwork_core::until::{default_until_target, target_to_minutes};
use deepwork_core::{format_duration, format_time};

use crate::a11y;
use crate::util::{
    AsyncFocusGuard, MODE_CHOICES, MODE_DURATION, MODE_UNTIL, UntilPicker, WrapToggleGroup,
    set_visible_with_fallback,
};
use crate::window::Ctx;

use super::state::{CHOICES, ImmediateFreezeState};

#[derive(Clone)]
pub(super) struct ImmediateSection {
    pub(super) root: gtk::Box,
    state: Rc<RefCell<ImmediateFreezeState>>,
    mode_toggles: WrapToggleGroup,
    toggles: WrapToggleGroup,
    custom: adw::SpinRow,
    immediate_group: adw::PreferencesGroup,
    until_preview: gtk::Label,
    until: UntilPicker,
    go: gtk::Button,
}

impl ImmediateSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let init_now = deepwork_core::now();
        let init_target = default_until_target(init_now, 30, None);
        let state = Rc::new(RefCell::new(ImmediateFreezeState::new()));

        let mode_toggles = WrapToggleGroup::new(MODE_CHOICES);
        a11y::set_label(
            mode_toggles.widget.upcast_ref::<gtk::Widget>(),
            "Freeze mode",
        );
        mode_toggles.set_active(Some(MODE_DURATION));

        let toggles = WrapToggleGroup::new(CHOICES);
        a11y::set_label(
            toggles.widget.upcast_ref::<gtk::Widget>(),
            "Freeze duration presets",
        );
        toggles.set_active(Some(30));

        let custom = adw::SpinRow::with_range(1.0, f64::from(MAX_FREEZE_MINUTES), 5.0);
        custom.set_title("Minutes");
        custom.set_value(30.0);
        let immediate_group = adw::PreferencesGroup::builder().title("Freeze now").build();
        immediate_group.add(&custom);

        let until_preview = gtk::Label::builder()
            .css_classes(["muted-text"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let until = UntilPicker::new(
            "Freeze until date",
            Some(until_preview.upcast_ref()),
            init_now,
            init_target,
        );

        let go = gtk::Button::builder()
            .label("Freeze for 30 min")
            .halign(gtk::Align::Center)
            .build();
        go.add_css_class("pill");
        go.add_css_class("destructive-action");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(14)
            .build();
        root.append(&mode_toggles.widget);
        root.append(&toggles.widget);
        root.append(&immediate_group);
        root.append(until.widget());
        root.append(&go);

        let section = Self {
            root,
            state,
            mode_toggles,
            toggles,
            custom,
            immediate_group,
            until_preview,
            until,
            go,
        };
        section.connect_signals(ctx);
        section
    }

    pub(super) fn update(&self, freeze_supported: bool, frozen: bool, fallbacks: &[&gtk::Widget]) {
        self.root.set_sensitive(freeze_supported);
        set_visible_with_fallback(&self.root, !frozen, fallbacks);
    }

    fn refresh(&self) {
        let (mode, minutes) = {
            let st = self.state.borrow();
            (st.mode, st.minutes)
        };
        if mode == MODE_DURATION {
            self.until.clear_error();
            self.go.set_label(&format!(
                "Freeze for {}",
                format_duration(minutes as f64 * 60.0)
            ));
            self.go
                .set_sensitive((1..=MAX_FREEZE_MINUTES).contains(&minutes));
            return;
        }
        let now = deepwork_core::now();
        let target = self.until.target();
        self.until.sync_date_label(now);
        let resolved = target
            .resolve()
            .and_then(|ts| target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours"));
        match resolved {
            Ok(m) => {
                self.until.clear_error();
                let until = format_time(now + m as f64 * 60.0);
                let dur = format_duration(m as f64 * 60.0);
                self.until_preview
                    .set_label(&format!("Until {until} ({dur})"));
                self.go.set_label(&format!("Freeze until {until}"));
                self.go.set_sensitive(true);
            }
            Err(msg) => {
                self.until.set_error(&msg);
                self.until_preview.set_label("");
                self.go.set_label("Freeze");
                self.go.set_sensitive(false);
            }
        }
    }

    fn set_minutes(&self, m: u32) {
        self.state.borrow_mut().minutes = m;
        self.refresh();
    }

    fn on_mode_changed(&self, next_mode: u32) {
        let minutes = {
            let mut st = self.state.borrow_mut();
            st.mode = next_mode;
            st.minutes
        };
        let is_until = next_mode == MODE_UNTIL;
        self.toggles.widget.set_visible(!is_until);
        self.immediate_group.set_visible(!is_until);
        self.until.set_visible(is_until);
        if is_until {
            self.until
                .reset_if_unpinned(deepwork_core::now(), minutes, None);
        }
        self.refresh();
    }

    fn resolve_freeze_minutes(&self, mode: u32, minutes: u32, now: f64) -> Result<u32, String> {
        if mode == MODE_DURATION {
            return Ok(minutes);
        }
        self.until
            .target()
            .resolve()
            .and_then(|ts| target_to_minutes(ts, now, MAX_FREEZE_MINUTES, None, "12 hours"))
    }

    fn on_go_clicked(&self, ctx: &Rc<Ctx>, btn: &gtk::Button) {
        let focus_guard = AsyncFocusGuard::capture(btn);
        let now = deepwork_core::now();
        let (mode, minutes) = {
            let st = self.state.borrow();
            (st.mode, st.minutes)
        };
        let resolved_minutes = match self.resolve_freeze_minutes(mode, minutes, now) {
            Ok(m) => m,
            Err(msg) => {
                self.until.set_error(&msg);
                self.refresh();
                focus_guard.restore();
                return;
            }
        };
        self.present_confirm_dialog(ctx, mode, resolved_minutes, now, focus_guard);
    }

    fn present_confirm_dialog(
        &self,
        ctx: &Rc<Ctx>,
        mode: u32,
        minutes: u32,
        now: f64,
        focus_guard: AsyncFocusGuard,
    ) {
        let section_start = self.clone();
        let section_done = self.clone();
        crate::dialogs::confirm_freeze_with_hooks(
            ctx,
            minutes,
            now,
            mode == MODE_UNTIL,
            move || {
                section_start.go.set_sensitive(false);
            },
            move || {
                section_done.refresh();
                focus_guard.restore();
            },
        );
    }

    fn connect_signals(&self, ctx: &Rc<Ctx>) {
        let s = self.clone();
        self.mode_toggles.connect_changed(move |next_mode| {
            s.on_mode_changed(next_mode);
        });

        let s = self.clone();
        self.toggles.connect_changed(move |m| {
            s.custom.set_value(m as f64);
            s.set_minutes(m);
        });

        let s = self.clone();
        self.custom.connect_value_notify(move |c| {
            let m = c.value() as u32;
            s.set_minutes(m);
            let matched = CHOICES.iter().find(|(x, _)| *x == m).map(|(x, _)| *x);
            s.toggles.set_active(matched);
        });

        let s = self.clone();
        self.until.connect_changed(move || {
            s.refresh();
        });

        let (s, ctx) = (self.clone(), ctx.clone());
        self.go.connect_clicked(move |btn| {
            s.on_go_clicked(&ctx, btn);
        });
    }
}
