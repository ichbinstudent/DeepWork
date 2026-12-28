//! Connecting this computer with the user's others.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::sync::{PlaceConfig, SyncCode, Where, known_folders};
use gtk::{Align, Justification, gio};

use super::extension::copy_on_click;
use super::{dialog_box, dialog_shell, dialog_shell_with_footer, presses};
use crate::a11y;
use crate::sync::{Link, SyncControl, SyncState};
use crate::util::{
    FormError, glib_escape, present_dialog_with_focus, text_button, vbox, wrap_label,
};
use crate::window::Ctx;

const JOIN: &str = "Settings → Sync & Backup → Add this computer";

fn step(title: &str, detail: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(glib_escape(detail))
        .build()
}

/// Shows the code that another computer needs, and what to do with it.
pub fn add_computer(ctx: &Rc<Ctx>, link: &Link) {
    let content = dialog_box(18);
    let code = link.code.to_string();
    // It's long.
    let (first, second) = code.split_at(18);
    let label = gtk::Label::builder()
        .label(format!("{first}\n{second}"))
        .justify(Justification::Center)
        .selectable(true)
        .css_classes(["sync-code"])
        .build();
    a11y::set_label(&label, &format!("Code: {code}"));
    let copy = text_button("Copy", &["pill"]);
    copy.set_halign(Align::Center);
    a11y::set_label(&copy, "Copy the code");
    copy_on_click(ctx, &copy, &code);
    let top = vbox(12).build();
    append!(top; label, copy);

    let steps = adw::PreferencesGroup::builder()
        .title("On your other computer")
        .build();
    let address = link.place.address();
    match &link.place {
        PlaceConfig::Folder { .. } => {
            steps.add(&step("1. Sync this folder there, too", &address));
            steps.add(&step("2. Open DeepWork", JOIN));
            steps.add(&step(
                "3. Enter the code",
                "And choose the folder as it's called there",
            ));
        }
        PlaceConfig::WebDav(_) => {
            steps.add(&step("1. Open DeepWork", JOIN));
            steps.add(&step(
                "2. Enter the code",
                "And the address, name, and password of the server",
            ));
        }
    }
    let secret = wrap_label(
        "Keep the code to yourself. With it and the files, others could read and change your \
         blocks.",
    );
    let secret = secret.css_classes(["caption", "muted-text"]).build();
    append!(content; top, steps, secret);
    let dialog = dialog_shell("Add Another Computer", 460, &content);
    present_dialog_with_focus(&dialog, &ctx.window, Some(&copy));
}

/// Where the computers meet: a folder that some program syncs, another one, or a server.
pub(super) struct Places {
    group: adw::PreferencesGroup,
    known: Vec<(gtk::CheckButton, PathBuf)>,
    pub(super) other: (gtk::CheckButton, adw::ActionRow),
    choose: gtk::Button,
    picked: RefCell<Option<PathBuf>>,
    server: gtk::CheckButton,
    login: adw::PreferencesGroup,
    pub(super) address: adw::EntryRow,
    pub(super) user: adw::EntryRow,
    pub(super) password: adw::PasswordEntryRow,
}

impl Places {
    pub(super) fn new(known: Vec<(&'static str, PathBuf)>) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title("Where your computers meet")
            .description(
                "DeepWork puts encrypted files there, and another program or your server brings \
                 them to your other computers.",
            )
            .build();
        let first = gtk::CheckButton::new();
        let radio = |title: &str, detail: &str| {
            let check = gtk::CheckButton::builder()
                .valign(Align::Center)
                .group(&first)
                .build();
            let row = step(title, detail);
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            group.add(&row);
            (check, row)
        };
        let known: Vec<_> = known
            .into_iter()
            .map(|(name, path)| (radio(name, &path.to_string_lossy()).0, path))
            .collect();
        let other = radio(
            if known.is_empty() {
                "A folder"
            } else {
                "Another folder"
            },
            "One that Syncthing, a cloud drive, or your network has on all of your computers",
        );
        let choose = text_button("Choose…", &[]);
        a11y::set_label(&choose, "Choose a folder");
        other.1.add_suffix(&choose);
        let (server, _) = radio(
            "My own server",
            "Nextcloud, a NAS, or another one with WebDAV",
        );
        known.first().map_or(&other.0, |known| &known.0).activate();

        let entry = |title: &str| {
            adw::EntryRow::builder()
                .title(title)
                .activates_default(true)
        };
        let login = adw::PreferencesGroup::builder()
            .description(
                "For Nextcloud, the address in your browser is enough. An app password, which \
                 you make there under Settings → Security, is better than your own.",
            )
            .visible(false)
            .build();
        let address = entry("Address, such as https://cloud.example.com").build();
        address.set_input_purpose(gtk::InputPurpose::Url);
        let user = entry("Name").build();
        let password = adw::PasswordEntryRow::builder()
            .title("Password")
            .activates_default(true)
            .build();
        append_rows(&login, &widgets![address, user, password]);
        server
            .bind_property("active", &login, "visible")
            .sync_create()
            .build();
        Rc::new(Self {
            group,
            known,
            other,
            choose,
            picked: RefCell::default(),
            server,
            login,
            address,
            user,
            password,
        })
    }

    /// Takes the folder that the user chose in a dialog.
    pub(super) fn pick(&self, folder: &Path) {
        let (check, row) = &self.other;
        row.set_subtitle(&glib_escape(&folder.to_string_lossy()));
        self.picked.replace(Some(folder.into()));
        check.set_active(true);
    }

    /// What was chosen, or what's missing for it.
    pub(super) fn chosen(&self) -> Result<Where, (&gtk::Widget, &'static str)> {
        if self.server.is_active() {
            let texts = [self.address.text(), self.user.text(), self.password.text()];
            let missing = [
                "Enter the address of the server",
                "Enter your name on the server",
                "Enter your password for the server",
            ];
            if let Some(i) = texts.iter().position(|text| text.trim().is_empty()) {
                let widget = widgets![self.address, self.user, self.password][i];
                return Err((widget, missing[i]));
            }
            let [address, user, password] = texts.map(String::from);
            return Ok(Where::Server {
                address,
                user,
                password,
            });
        }
        let known = self.known.iter().find(|(check, _)| check.is_active());
        let folder = known.map(|(_, path)| path.clone());
        folder
            .or_else(|| self.picked.borrow().clone())
            .map(Where::Folder)
            .ok_or((self.choose.upcast_ref(), "Choose the folder"))
    }
}

fn append_rows(group: &adw::PreferencesGroup, rows: &[&gtk::Widget]) {
    rows.iter().for_each(|row| group.add(*row));
}

/// Lets the user turn sync on, on their first computer or, with the code from there, on
/// another one.
pub async fn set_up_sync(ctx: &Rc<Ctx>, control: &Rc<SyncControl>, is_first: bool) {
    let known = gio::spawn_blocking(known_folders).await;
    let places = Places::new(known.unwrap_or_default());
    run_set_up(ctx, control, is_first, &places).await;
}

pub(super) async fn run_set_up(
    ctx: &Rc<Ctx>,
    control: &Rc<SyncControl>,
    is_first: bool,
    places: &Rc<Places>,
) {
    let content = dialog_box(18);
    let code = adw::EntryRow::builder()
        .title("Code")
        .activates_default(true)
        .build();
    let code_error = FormError::new(&code);
    if !is_first {
        let group = adw::PreferencesGroup::builder()
            .title("Code from your other computer")
            .description("It shows it under Settings → Sync &amp; Backup → Add Computer.")
            .build();
        group.add(&code);
        group.add(&code_error.list_row());
        content.append(&group);
    }
    code.connect_changed(with!([code_error], move |code| {
        let typo = SyncCode::parse(&code.text()).err();
        let typo = typo.filter(|e| *e == deepwork_core::sync::BadCode::Typo);
        code_error.show(typo.map(|e| e.to_string()).as_deref());
    }));
    let hint = wrap_label(
        "No folder like that yet? <a href=\"https://syncthing.net\">Syncthing</a> is free and \
         sends files straight from one computer to the other, without an account or a server.",
    );
    let hint = hint.use_markup(true).css_classes(["caption"]).build();
    let error = FormError::unbound();
    append!(content; places.group, places.login, hint);

    let submit = text_button("Turn On Sync", &["suggested-action", "pill"]);
    submit.set_halign(Align::Center);
    let title = if is_first {
        "Set Up Sync"
    } else {
        "Add This Computer"
    };
    let footer = widgets![error.widget(), submit];
    let dialog = dialog_shell_with_footer(title, 480, &content, &footer);
    dialog.set_default_widget(Some(&submit));
    places
        .choose
        .connect_clicked(with!([ctx, places], move |_| {
            crate::util::spawn(with!([ctx, places], async move {
                let dialog = gtk::FileDialog::builder().title("Choose the folder");
                let dialog = dialog.modal(true).build();
                let folder = dialog.select_folder_future(Some(&ctx.window)).await;
                if let Some(path) = folder.ok().and_then(|folder| folder.path()) {
                    places.pick(&path);
                }
            }));
        }));
    let pressed = presses(&dialog, &[&submit]);
    let first = if is_first {
        None
    } else {
        Some(code.upcast_ref::<gtk::Widget>())
    };
    present_dialog_with_focus(&dialog, &ctx.window, first);

    while pressed.recv().await.is_ok() {
        error.clear();
        let secret = if is_first {
            None
        } else {
            match SyncCode::parse(&code.text()) {
                Ok(secret) => Some(secret),
                Err(e) => {
                    code_error.show(Some(&e.to_string()));
                    code.grab_focus();
                    continue;
                }
            }
        };
        let place = match places.chosen() {
            Ok(place) => place,
            Err((widget, missing)) => {
                error.set(missing);
                widget.grab_focus();
                continue;
            }
        };
        submit.set_label("Connecting…");
        content.set_sensitive(false);
        submit.set_sensitive(false);
        let result = control.set_up(place, secret).await;
        if pressed.is_closed() {
            // The user changed their mind in the meantime.
            if result.is_ok() {
                let _ = control.turn_off().await;
            }
            return;
        }
        submit.set_label("Turn On Sync");
        content.set_sensitive(true);
        submit.set_sensitive(true);
        match result {
            Ok(()) => break,
            Err(e) => {
                error.set(&e);
                submit.grab_focus();
            }
        }
    }
    if pressed.is_closed() {
        return;
    }
    dialog.close();
    match control.state() {
        SyncState::On(link) if is_first => add_computer(ctx, &link),
        _ => ctx.toast("This computer syncs with your others now"),
    }
}

#[cfg(all(test, unix))]
mod tests;
