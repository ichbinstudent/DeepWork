//! "Sync": the same blocks on all of the user's computers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::sync::{Computer, OtherComputer, PlaceConfig, Waiting};
use deepwork_core::{english_list, format_time, now};
use gtk::Align;

use crate::a11y;
use crate::dialogs::{add_computer, set_up_sync};
use crate::sync::{Link, SyncControl, SyncState};
use crate::util::{
    AsyncFocusGuard, action_button_row, ask, boxed_list, decorative_icon, decorative_image,
    glib_escape, icon_button_labeled, on_click, rebuild_listbox, set_control_name, set_row_key,
    text_button, vbox,
};
use crate::window::Ctx;

/// A computer that is on writes at least once an hour.
const CONNECTED: f64 = 1.5 * 3600.0;

/// How the sync is doing.
#[derive(Debug, PartialEq, Eq)]
struct Summary {
    icon: &'static str,
    title: &'static str,
    detail: String,
}

fn summary(link: &Link) -> Summary {
    let say = |icon, title, detail: &str| Summary {
        icon,
        title,
        detail: detail.into(),
    };
    let Some(report) = &link.report else {
        return say(LOADING, "Looking for your other computers…", "");
    };
    if let Some(problem) = &report.problem {
        return say(
            "dialog-warning-symbolic",
            "Not syncing right now",
            &problem.to_string(),
        );
    }
    if report.is_joining {
        let detail = "Its files aren't there yet. Check that DeepWork runs there, and that both \
                      computers have the same folder";
        return say(LOADING, "Waiting for your other computer", detail);
    }
    let names: Vec<_> = report
        .others
        .iter()
        .map(|o| o.computer.name.clone())
        .collect();
    match names.is_empty() {
        true => say(
            "computer-symbolic",
            "Ready for your other computers",
            "Add the next one with the code",
        ),
        false => say(
            "object-select-symbolic",
            "Up to date",
            &format!("With {}", english_list(&names)),
        ),
    }
}

const LOADING: &str = "content-loading-symbolic";

fn os_name(computer: &Computer) -> &str {
    match computer.os.as_str() {
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

fn describe(other: &OtherComputer, now: f64) -> String {
    let seen = if now - other.seen_at < CONNECTED {
        "connected".into()
    } else {
        format!("last seen {}", format_time(other.seen_at))
    };
    format!("{} · {seen}", os_name(&other.computer))
}

/// A row for each computer: its ID, name, and what else there is to say.
type ComputerRows = Vec<(String, String, String)>;

pub(super) struct SyncSection {
    ctx: Rc<Ctx>,
    control: Rc<SyncControl>,
    widget: gtk::Box,
    off: adw::PreferencesGroup,
    failed: adw::PreferencesGroup,
    failure: adw::ActionRow,
    on: gtk::Box,
    status: adw::ActionRow,
    status_icon: gtk::Image,
    sync_now: gtk::Button,
    place: adw::ActionRow,
    sessions: adw::SwitchRow,
    computers: gtk::ListBox,
    add: gtk::Button,
    waiting: adw::PreferencesGroup,
    waiting_list: gtk::ListBox,
    turn_off: gtk::Button,
    shown_computers: RefCell<ComputerRows>,
    shown_waiting: RefCell<Vec<Waiting>>,
    /// While the switch follows the state.
    following: Cell<bool>,
}

fn row(title: &str, detail: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(detail)
        .build()
}

/// What is shown as long as sync is off.
fn build_off(ctx: &Rc<Ctx>, control: &Rc<SyncControl>) -> adw::PreferencesGroup {
    let start = adw::PreferencesGroup::builder()
        .title("Several computers")
        .description(
            "Have the same blocks on all of your computers. They meet in a folder that you sync \
             anyway, or on a server of yours. DeepWork encrypts everything, and you need no \
             account.",
        )
        .build();
    let (first, first_btn) = action_button_row(
        "Set up the first computer",
        "Choose where your computers meet, and get a code for the others",
        "Set Up…",
        &[],
        "Set up the first computer",
    );
    let (next, next_btn) = action_button_row(
        "Add this computer",
        "Another computer of yours syncs already, and shows you a code",
        "Enter Code…",
        &[],
        "Enter the code of another computer",
    );
    for (button, is_first) in [(&first_btn, true), (&next_btn, false)] {
        on_click(
            button,
            with!([ctx, control], move || {
                with!([ctx, control], async move {
                    set_up_sync(&ctx, &control, is_first).await;
                })
            }),
        );
    }
    start.add(&first);
    start.add(&next);

    let about = adw::ExpanderRow::builder()
        .title("What is synced")
        .subtitle("Blocks, your own lists, settings, running sessions, and statistics")
        .build();
    for (icon, title, detail) in [
        (
            "dw-sync-symbolic",
            "Blocks, schedules, your own lists, and settings",
            "What you change on one computer changes on the others",
        ),
        (
            "dw-focus-symbolic",
            "Running sessions",
            "Start one on your laptop, and your desktop computer blocks, too. You can turn this \
             off",
        ),
        (
            "dw-chart-symbolic",
            "Statistics",
            "Your streak goes on whichever computer you use. Time at two of them at once counts \
             once",
        ),
        (
            "changes-prevent-symbolic",
            "No way around a lock",
            "What is locked on one computer can't be weakened from another one",
        ),
        (
            "dw-owl-symbolic",
            "Focus Coach stays here",
            "What the coach saw and wrote down doesn't leave this computer",
        ),
    ] {
        let row = row(title, detail);
        row.add_prefix(&decorative_icon(icon));
        about.add_row(&row);
    }
    start.add(&about);
    start
}

impl SyncSection {
    pub fn new(ctx: &Rc<Ctx>, control: &Rc<SyncControl>) -> Rc<Self> {
        let off = build_off(ctx, control);

        let failed = adw::PreferencesGroup::builder()
            .title("Several computers")
            .build();
        let failure = row("Sync doesn't start", "");
        failure.add_prefix(&decorative_icon("dialog-warning-symbolic"));
        let retry = text_button("Try Again", &[]);
        retry.connect_clicked(with!([control], move |_| control.start()));
        let give_up = text_button("Turn Off…", &[]);
        a11y::set_label(&give_up, "Turn off sync");
        failure.add_suffix(&retry);
        failure.add_suffix(&give_up);
        failed.add(&failure);

        let status_group = adw::PreferencesGroup::builder()
            .title("Several computers")
            .build();
        let (status, sync_now) = action_button_row("", "", "Sync Now", &[], "Sync now");
        let status_icon = decorative_image();
        status.add_prefix(&status_icon);
        let place = row("", "");
        place.set_subtitle_selectable(true);
        let sessions = adw::SwitchRow::builder()
            .title("Run sessions on all computers")
            .subtitle("A session that you start or stop on one starts or stops on the others")
            .build();
        status_group.add(&status);
        status_group.add(&place);
        status_group.add(&sessions);

        let waiting = adw::PreferencesGroup::builder()
            .title("Changes that wait")
            .description(
                "They come from your other computers and aren't possible here right now. \
                 DeepWork keeps trying.",
            )
            .build();
        let waiting_list = boxed_list("Changes that wait");
        waiting.add(&waiting_list);

        let computers_group = adw::PreferencesGroup::builder()
            .title("Your computers")
            .build();
        let add = text_button("Add Computer…", &["flat"]);
        computers_group.set_header_suffix(Some(&add));
        let computers = boxed_list("Your computers");
        computers_group.add(&computers);

        let end = adw::PreferencesGroup::new();
        let (off_row, turn_off) = action_button_row(
            "Turn off sync",
            "Your blocks stay on all of your computers",
            "Turn Off…",
            &[],
            "Turn off sync",
        );
        end.add(&off_row);

        let on = vbox(24).build();
        append!(on; status_group, waiting, computers_group, end);
        let widget = vbox(24).build();
        append!(widget; off, failed, on);

        let section = Rc::new(Self {
            ctx: ctx.clone(),
            control: control.clone(),
            widget,
            off,
            failed,
            failure,
            on,
            status,
            status_icon,
            sync_now,
            place,
            sessions,
            computers,
            add,
            waiting,
            waiting_list,
            turn_off,
            shown_computers: RefCell::default(),
            shown_waiting: RefCell::default(),
            following: Cell::new(false),
        });
        section.connect(&give_up);
        section.update();
        section
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.widget
    }

    fn connect(self: &Rc<Self>, give_up: &gtk::Button) {
        self.control
            .connect_changed(weak!([section = self], || section.update()));
        // Somebody may have used `deepworkctl` in the meantime.
        self.widget
            .connect_map(weak!([section = self], |_: &_| section.control.start()));
        on_click(
            &self.sync_now,
            with!([section = self], move || {
                with!([section], async move { section.sync_now().await })
            }),
        );
        self.sessions
            .connect_active_notify(weak!([section = self], |switch: &adw::SwitchRow| {
                if !section.following.get() {
                    section.control.share_sessions(switch.is_active());
                }
            }));
        self.add.connect_clicked(weak!(
            [section = self],
            |_: &_| if let SyncState::On(link) = section.control.state() {
                add_computer(&section.ctx, &link);
            }
        ));
        for button in [&self.turn_off, give_up] {
            on_click(
                button,
                with!([section = self, button], move || {
                    with!([section, button], async move {
                        button.set_sensitive(false);
                        section.turn_off().await;
                        button.set_sensitive(true);
                    })
                }),
            );
        }
    }

    async fn sync_now(&self) {
        let focus = AsyncFocusGuard::capture(&self.sync_now);
        self.sync_now.set_sensitive(false);
        let report = self.control.hurry().await;
        self.sync_now.set_sensitive(true);
        focus.restore();
        // The row tells the rest.
        if report.is_some_and(|r| r.problem.is_none() && !r.others.is_empty()) {
            self.ctx.toast("Synced with your other computers");
        }
    }

    async fn turn_off(&self) {
        let heading = "Turn off sync?";
        let text = "Your blocks stay on this computer and on the others. What you change after \
                    that stays on the computer where you change it.";
        let answers = ["Cancel", "Turn Off"];
        if ask(&self.ctx.window, heading, text, answers, &[]).await
            && let Err(error) = self.control.turn_off().await
        {
            self.ctx.toast_error(&error);
        }
    }

    fn update(self: &Rc<Self>) {
        let state = self.control.state();
        self.off
            .set_visible(matches!(state, SyncState::Off | SyncState::Unavailable));
        self.off.set_sensitive(state != SyncState::Unavailable);
        self.failed
            .set_visible(matches!(state, SyncState::Failed(_)));
        self.on.set_visible(matches!(state, SyncState::On(_)));
        match state {
            SyncState::Failed(error) => self.failure.set_subtitle(&glib_escape(&error)),
            SyncState::On(link) => self.show(&link),
            _ => {}
        }
    }

    fn show(self: &Rc<Self>, link: &Link) {
        let Summary {
            icon,
            title,
            detail,
        } = summary(link);
        self.status_icon.set_icon_name(Some(icon));
        self.status.set_title(title);
        self.status.set_subtitle(&glib_escape(&detail));
        self.place.set_title(match link.place {
            PlaceConfig::Folder { .. } => "Folder",
            PlaceConfig::WebDav(_) => "Server",
        });
        self.place.set_subtitle(&glib_escape(&link.place.address()));
        self.following.set(true);
        self.sessions.set_active(link.shares_sessions);
        self.following.set(false);

        let report = link.report.clone().unwrap_or_default();
        self.show_computers(link, &report.others);
        self.waiting.set_visible(!report.waiting.is_empty());
        if *self.shown_waiting.borrow() != report.waiting {
            rebuild_listbox(&self.waiting_list, &widgets![self.sync_now], |list| {
                for change in &report.waiting {
                    let detail = if change.is_impossible {
                        "Not possible on this computer"
                    } else {
                        ""
                    };
                    list.append(&row(&glib_escape(&change.text), detail));
                }
            });
            self.shown_waiting.replace(report.waiting);
        }
    }

    fn show_computers(self: &Rc<Self>, link: &Link, others: &[OtherComputer]) {
        let this = &link.computer;
        let os = os_name(this);
        let mut rows: ComputerRows = vec![(
            String::new(),
            this.name.clone(),
            format!("{os} · this computer"),
        )];
        rows.extend(others.iter().map(|other| {
            let computer = &other.computer;
            let detail = describe(other, now());
            (computer.id.clone(), computer.name.clone(), detail)
        }));
        if *self.shown_computers.borrow() == rows {
            return;
        }
        rebuild_listbox(&self.computers, &widgets![self.add], |list| {
            for (id, name, detail) in &rows {
                let row = row(&glib_escape(name), detail);
                row.add_prefix(&decorative_icon("computer-symbolic"));
                set_row_key(&row, id);
                if let Some(other) = others.iter().find(|other| other.computer.id == *id) {
                    row.add_suffix(&self.remove_button(&other.computer));
                }
                list.append(&row);
            }
        });
        self.shown_computers.replace(rows);
    }

    fn remove_button(self: &Rc<Self>, computer: &Computer) -> gtk::Button {
        let name = &computer.name;
        let label = format!("Remove the computer {name}");
        let button = icon_button_labeled("user-trash-symbolic", "Remove", &label);
        button.set_valign(Align::Center);
        set_control_name(&button, "remove");
        on_click(
            &button,
            with!([section = self, computer], move || {
                with!([section, computer], async move {
                    section.remove(computer).await;
                })
            }),
        );
        button
    }

    async fn remove(&self, computer: Computer) {
        let heading = format!("Remove “{}”?", computer.name);
        let text = "Do this for a computer that you don't use any more. Its focus time then \
                    doesn't count in the statistics of the others. A computer that still syncs \
                    comes back by itself.";
        let answers = ["Cancel", "Remove"];
        if ask(&self.ctx.window, &heading, text, answers, &[]).await
            && let Err(error) = self.control.forget(computer).await
        {
            self.ctx.toast_error(&error);
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
