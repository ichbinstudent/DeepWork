//! Lock type and protection-date controls for the block editor.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::format_time;
use deepwork_core::model::{
    LockKind, MAX_COOLDOWN_MINUTES, MAX_PROTECT_SECONDS, MAX_RANDOM_LENGTH, MIN_COOLDOWN_MINUTES,
    MIN_RANDOM_LENGTH,
};
use deepwork_core::protocol::Capabilities;
use gtk::{gdk, glib};

use super::{Editor, group};
use crate::a11y;
use crate::util::{FormError, decorative_icon, present_alert_dialog_with_focus, text_button};

/// Returns true when saving should prompt for Hardcore confirmation.
pub(crate) fn needs_hardcore_confirm(lock: LockKind, original_lock: LockKind) -> bool {
    lock == LockKind::Hardcore && original_lock != LockKind::Hardcore
}

/// Hardcore takes administrator rights away, so make sure that's wanted before saving.
pub(super) fn confirm_hardcore(ed: &Rc<Editor>, on_confirm: impl FnOnce() + 'static) {
    let name = ed.draft.borrow().config.name.clone();
    let mut body = format!(
        "While “{name}” runs, nobody on this computer gets administrator rights:\n\n\
         • sudo, su, pkexec and run0 are refused, and admin passwords stop working\n\
         • software can't be installed, updated or removed\n\
         • the clock can't be changed\n\
         • VPN apps, Tor and web proxies are blocked\n\n\
         There is no way to end it early, not even by restarting. If something needs \
         administrator rights, it has to wait until the block is over."
    );
    let groups = crate::util::root_equivalent_groups();
    if !groups.is_empty() {
        body.push_str(&format!(
            "\n\nYou're in the {} group, which can still get administrator rights. Leave it \
             if you want no way around the block.",
            groups.join(" and ")
        ));
    }
    let d = adw::AlertDialog::new(Some("Use hardcore mode?"), Some(&body));
    d.add_response("cancel", "Cancel");
    d.add_response("hardcore", "Use Hardcore");
    d.set_response_appearance("hardcore", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let on_confirm = Cell::new(Some(on_confirm));
    present_alert_dialog_with_focus(&d, &ed.ctx.window, &[], move |r| {
        if r == "hardcore"
            && let Some(confirm) = on_confirm.take()
        {
            confirm();
        }
    });
}

fn end_of_day(date: &glib::DateTime) -> f64 {
    glib::DateTime::from_local(date.year(), date.month(), date.day_of_month(), 23, 59, 59.0)
        .map(|d| d.to_unix() as f64)
        .unwrap_or(0.0)
}

fn validate_protect_date(ts: f64, now: f64, lock: LockKind) -> Result<(), &'static str> {
    if ts <= now {
        return Err("Pick a date in the future");
    }
    if ts > now + MAX_PROTECT_SECONDS {
        return Err("Protection date can be at most 90 days from now");
    }
    if lock == LockKind::None {
        return Err("Choose a lock type first");
    }
    Ok(())
}

fn initial_protect_date(protect_until: f64, now: f64) -> Option<glib::DateTime> {
    if protect_until > now {
        glib::DateTime::from_unix_local(protect_until as i64).ok()
    } else {
        glib::DateTime::now_local()
            .ok()
            .and_then(|d| d.add_days(1).ok())
    }
}

#[derive(Clone)]
struct ProtectUntilPopover {
    ed: Rc<Editor>,
    row: adw::ActionRow,
    cal: gtk::Calendar,
    cal_status: gtk::Label,
    protect_error: FormError,
    apply: gtk::Button,
    pop: gtk::Popover,
    date_btn: gtk::MenuButton,
}

impl ProtectUntilPopover {
    fn new(ed: &Rc<Editor>, lock: LockKind, protect_until: f64, locked: bool) -> Self {
        let row = adw::ActionRow::builder()
            .title("Protect settings until")
            .build();
        let cal = gtk::Calendar::new();
        a11y::set_label(&cal, "Protect until date");
        let protect_error = FormError::new(&cal);
        let cal_status = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "muted-text"])
            .build();
        let clear = text_button("Turn Off", &["flat"]);
        clear.set_sensitive(!locked);
        clear.set_hexpand(true);
        clear.set_halign(gtk::Align::Start);
        let apply = text_button("Apply", &["suggested-action"]);
        apply.set_halign(gtk::Align::End);
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        actions.append(&clear);
        actions.append(&apply);
        let pop_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        pop_box.append(&cal);
        pop_box.append(&cal_status);
        pop_box.append(protect_error.widget());
        pop_box.append(&actions);
        let pop = gtk::Popover::builder().child(&pop_box).build();
        pop.set_default_widget(Some(&apply));
        let date_btn = gtk::MenuButton::builder()
            .icon_name("x-office-calendar-symbolic")
            .tooltip_text("Choose protect-until date")
            .popover(&pop)
            .valign(gtk::Align::Center)
            .build();
        a11y::set_label(&date_btn, "Choose protect-until date");
        date_btn.add_css_class("flat");
        date_btn.set_sensitive(lock != LockKind::None);
        row.add_suffix(&date_btn);

        let helper = Self {
            ed: ed.clone(),
            row,
            cal,
            cal_status,
            protect_error,
            apply,
            pop,
            date_btn,
        };
        helper.update_subtitle(protect_until);
        helper.connect_signals(&clear);
        helper
    }

    fn row(&self) -> &adw::ActionRow {
        &self.row
    }

    fn set_sensitive(&self, sensitive: bool) {
        self.date_btn.set_sensitive(sensitive);
    }

    fn update_subtitle(&self, ts: f64) {
        let lock = self.ed.draft.borrow().config.lock;
        let how = match lock {
            LockKind::Random => "Typing the random text lifts it early.",
            LockKind::Password => "The password lifts it early.",
            LockKind::Cooldown => "Waiting out the cooldown lifts it early.",
            LockKind::Restart => "Restarting the computer lifts it early.",
            LockKind::Strict | LockKind::Hardcore | LockKind::None => "Nothing lifts it early.",
        };
        self.row.set_subtitle(&if lock == LockKind::None {
            "Choose a lock type above to use this".to_string()
        } else if ts > deepwork_core::now() {
            format!(
                "{}: no stopping, deleting or weakening, even while it's off. {how}",
                format_time(ts)
            )
        } else {
            format!("Off. {how}")
        });
    }

    fn sync_calendar_status(&self) {
        let ts = end_of_day(&self.cal.date());
        let lock = self.ed.draft.borrow().config.lock;
        match validate_protect_date(ts, deepwork_core::now(), lock) {
            Ok(()) => {
                self.protect_error.clear();
                self.cal_status
                    .set_label(&format!("Protect until {}", format_time(ts)));
                self.cal_status.set_visible(true);
                self.apply.set_sensitive(true);
            }
            Err(msg) => {
                self.cal_status.set_visible(false);
                if !self.protect_error.is_showing(msg) {
                    self.protect_error.set(msg);
                }
                self.apply.set_sensitive(false);
            }
        }
    }

    fn commit(&self) {
        let ts = end_of_day(&self.cal.date());
        let lock = self.ed.draft.borrow().config.lock;
        if validate_protect_date(ts, deepwork_core::now(), lock).is_err() {
            self.sync_calendar_status();
            return;
        }
        self.protect_error.clear();
        self.ed.draft.borrow_mut().config.protect_until = ts;
        self.update_subtitle(ts);
        self.pop.popdown();
    }

    fn connect_signals(&self, clear: &gtk::Button) {
        {
            let protect_error = self.protect_error.clone();
            self.pop.connect_closed(move |_| protect_error.clear());
        }
        {
            let h = self.clone();
            self.cal
                .connect_day_selected(move |_| h.sync_calendar_status());
        }
        {
            let h = self.clone();
            self.cal
                .connect_prev_month(move |_| h.sync_calendar_status());
        }
        {
            let h = self.clone();
            self.cal
                .connect_next_month(move |_| h.sync_calendar_status());
        }
        {
            let h = self.clone();
            self.cal
                .connect_prev_year(move |_| h.sync_calendar_status());
        }
        {
            let h = self.clone();
            self.cal
                .connect_next_year(move |_| h.sync_calendar_status());
        }
        {
            let h = self.clone();
            self.apply.connect_clicked(move |_| h.commit());
        }
        {
            let key_ctrl = gtk::EventControllerKey::new();
            let h = self.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                let blocked_mods = gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK;
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                    && !mods.intersects(blocked_mods)
                {
                    h.commit();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            self.cal.add_controller(key_ctrl);
        }
        {
            let h = self.clone();
            self.pop.connect_show(move |_| {
                let ts = h.ed.draft.borrow().config.protect_until;
                if let Some(dt) = initial_protect_date(ts, deepwork_core::now()) {
                    h.cal.select_day(&dt);
                }
                h.sync_calendar_status();
                h.cal.grab_focus();
            });
        }
        {
            let h = self.clone();
            clear.connect_clicked(move |_| {
                h.protect_error.clear();
                h.ed.draft.borrow_mut().config.protect_until = 0.0;
                h.update_subtitle(0.0);
                h.pop.popdown();
            });
        }
    }
}

pub(super) fn build_lock_group(
    ed: &Rc<Editor>,
    caps: &Capabilities,
    sched_hint: &adw::ActionRow,
) -> (adw::PreferencesGroup, FormError) {
    let (cfg, original, locked) = {
        let draft = ed.draft.borrow();
        (draft.config.clone(), draft.original.clone(), draft.locked)
    };
    let lock_group = group(
        "Lock",
        "Make it hard to give up early. While the block is on, in a session or during its \
         scheduled times, a locked block can't be stopped, deleted or weakened, and its \
         schedule can't be turned off. Once it's off, you can change anything.",
    );
    // Only the locks this OS supports (plus the block's current one).
    let kinds: Rc<Vec<LockKind>> = Rc::new(
        LockKind::ALL
            .into_iter()
            .filter(|k| caps.supports_lock(*k) || *k == cfg.lock)
            .collect(),
    );
    let model = gtk::StringList::new(&kinds.iter().map(|l| l.label()).collect::<Vec<_>>());
    let lock_row = adw::ComboRow::builder()
        .title("Lock type")
        .model(&model)
        .build();
    lock_row.set_selected(kinds.iter().position(|l| *l == cfg.lock).unwrap_or(0) as u32);
    lock_row.set_subtitle(cfg.lock.description());
    let random_len =
        adw::SpinRow::with_range(MIN_RANDOM_LENGTH as f64, MAX_RANDOM_LENGTH as f64, 8.0);
    random_len.set_title("Characters to type");
    random_len.set_subtitle("Longer is harder to get through on a whim");
    random_len.set_value(cfg.random_length as f64);
    let cooldown_mins = adw::SpinRow::with_range(
        MIN_COOLDOWN_MINUTES as f64,
        MAX_COOLDOWN_MINUTES as f64,
        5.0,
    );
    cooldown_mins.set_title("Cooldown delay (minutes)");
    cooldown_mins.set_subtitle("Wait time required before unlocking early");
    cooldown_mins.set_value(cfg.cooldown_minutes as f64);
    let password = ed.password.clone();
    let password_error = FormError::new(&password);
    password_error.clear_on_changed(&password);
    let hardcore_row = adw::ActionRow::builder()
        .title("Hardcore mode")
        .subtitle(
            "While the block runs, nobody on this computer gets administrator rights: no sudo, \
             su, pkexec or admin passwords, no installing software and no changing the clock. \
             VPN apps, Tor and web proxies are blocked, and encrypted DNS blocking and HTTPS \
             filtering are always on. Restarting doesn't end it. At most 7 days in a row, \
             counting every hardcore block.",
        )
        .build();
    hardcore_row.add_prefix(&decorative_icon("dialog-warning-symbolic"));
    hardcore_row.add_css_class("warning");
    let sync_lock_rows = {
        let (random_len, cooldown_mins, password, password_error, hardcore_row) = (
            random_len.clone(),
            cooldown_mins.clone(),
            password.clone(),
            password_error.clone(),
            hardcore_row.clone(),
        );
        move |k: LockKind| {
            random_len.set_visible(k == LockKind::Random);
            cooldown_mins.set_visible(k == LockKind::Cooldown);
            password.set_visible(k == LockKind::Password);
            if k != LockKind::Password {
                password_error.clear();
            }
            hardcore_row.set_visible(k == LockKind::Hardcore);
        }
    };
    sync_lock_rows(cfg.lock);

    let protect = ProtectUntilPopover::new(ed, cfg.lock, cfg.protect_until, locked);
    {
        let ed = ed.clone();
        let hint = sched_hint.clone();
        let hardcore_row = hardcore_row.clone();
        let protect = protect.clone();
        let kinds = kinds.clone();
        lock_row.connect_selected_notify(move |row| {
            let k = kinds[row.selected() as usize];
            let was_hardcore = hardcore_row.is_visible();
            row.set_subtitle(k.description());
            ed.draft.borrow_mut().config.lock = k;
            sync_lock_rows(k);
            if !was_hardcore && k == LockKind::Hardcore {
                let subtitle = hardcore_row.subtitle().unwrap_or_default();
                ed.ctx.announce(
                    &format!("{}. {subtitle}", hardcore_row.title()),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            hint.set_visible(ed.draft.borrow().config.schedule_enabled && k == LockKind::None);
            // A protection date follows the lock type, so it needs one.
            if k == LockKind::None {
                ed.draft.borrow_mut().config.protect_until = 0.0;
            }
            protect.set_sensitive(k != LockKind::None);
            let ts = ed.draft.borrow().config.protect_until;
            protect.update_subtitle(ts);
            ed.refresh_usage_limit();
        });
    }
    {
        let ed = ed.clone();
        random_len.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.random_length = r.value() as u32
        });
    }
    {
        let ed = ed.clone();
        cooldown_mins.connect_value_notify(move |r| {
            ed.draft.borrow_mut().config.cooldown_minutes = r.value() as u32
        });
    }
    if locked {
        // Mirror the daemon's rules so the form only offers allowed changes.
        lock_row.set_sensitive(false);
        password.set_sensitive(false);
        random_len
            .adjustment()
            .set_lower((original.random_length as f64).max(MIN_RANDOM_LENGTH as f64));
        cooldown_mins
            .adjustment()
            .set_lower(original.cooldown_minutes as f64);
    }
    lock_group.add(&lock_row);
    lock_group.add(&hardcore_row);
    lock_group.add(&random_len);
    lock_group.add(&cooldown_mins);
    lock_group.add(&password);
    lock_group.add(&password_error.list_row());
    lock_group.add(protect.row());

    (lock_group, password_error)
}

#[cfg(test)]
mod tests;
