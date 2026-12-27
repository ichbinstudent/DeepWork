use deepwork_core::testing::{Machine, temp_dir};

use super::*;
use crate::sync::tests::{control_of, link};
use crate::util::spawn;
use crate::util::tests::{Find, assert_controls_exposed, run_on_gtk_thread, wait_for};
use crate::window::tests::{TestCtx, test_ctx};

/// Opens the dialog, on a computer with a synced folder there.
fn open(
    ctx: &TestCtx,
    control: &Rc<SyncControl>,
    is_first: bool,
    folder: &Path,
) -> (adw::Dialog, Rc<Places>) {
    let places = Places::new(vec![("Syncthing", folder.into())]);
    let ctx = Rc::clone(ctx);
    spawn(with!([ctx, control, places], async move {
        run_set_up(&ctx, &control, is_first, &places).await;
    }));
    (ctx.dialog(), places)
}

#[test]
fn the_first_computer_gets_a_code_for_the_next() {
    run_on_gtk_thread(|| {
        let (ctx, here, shared) = (test_ctx([]), Machine::new(&["Social"]), temp_dir());
        ctx.open();
        let control = control_of(&here);
        let (dialog, _) = open(&ctx, &control, true, &shared);
        assert_eq!(dialog.title(), "Set Up Sync");
        assert!(dialog.find_titled::<adw::EntryRow>("Code").is_none());
        assert!(dialog.check("Syncthing").is_active());
        assert_controls_exposed(dialog.upcast_ref());
        dialog.press("Turn On Sync");
        wait_for(|| ctx.dialog().title() == "Add Another Computer");

        let code = link(&control).code.to_string();
        let (first, second) = code.split_at(18);
        let next = ctx.dialog();
        assert!(next.says(&format!("{first}\n{second}")));
        let folder = shared.join("DeepWork Sync");
        let step: adw::ActionRow = next.titled("1. Sync this folder there, too");
        assert_eq!(step.subtitle().unwrap(), folder.display().to_string());
        assert_controls_exposed(next.upcast_ref());
        next.press("Copy");
        assert!(next.find_button("Copied").is_some());
    });
}

#[test]
fn the_next_computer_needs_the_right_code_and_folder() {
    run_on_gtk_thread(|| {
        let (ctx, here, shared) = (test_ctx([]), Machine::new(&["Social"]), temp_dir());
        let there = Machine::new(&["News"]);
        ctx.open();
        let control = control_of(&here);
        let right = there.sync(&*shared, None).0;
        let (dialog, places) = open(&ctx, &control, false, &temp_dir());
        assert_eq!(dialog.title(), "Add This Computer");
        let code: adw::EntryRow = dialog.titled("Code");
        let says =
            |text: &str| dialog.has(|l: &gtk::Label| l.is_visible() && l.label().contains(text));
        let submit = || dialog.press("Turn On Sync");

        submit();
        wait_for(|| says("has 30 characters, not 0"));
        code.set_text("ABCDE");
        assert!(!says("has 30 characters"));
        code.set_text(&"A".repeat(30));
        assert!(says("a typo in this code"));

        code.set_text(&SyncCode::random().to_string());
        assert!(!says("a typo in this code"));
        places.pick(&shared);
        assert!(dialog.check("Another folder").is_active());
        assert!(!dialog.check("Syncthing").is_active());
        submit();
        wait_for(|| says("computers with another code"));
        assert_eq!(control.state(), SyncState::Off);

        code.set_text(&right.to_string().to_lowercase());
        submit();
        wait_for(|| matches!(control.state(), SyncState::On(_)));
        wait_for(|| ctx.window.visible_dialog().is_none());
        wait_for(|| here.blocks().len() == 2);
        assert_eq!(here.blocks(), ["News", "Social"]);
    });
}

#[test]
fn a_place_must_be_complete() {
    run_on_gtk_thread(|| {
        let missing = |places: &Places| places.chosen().err().map(|(_, what)| what);
        let places = Places::new(vec![]);
        assert_eq!(missing(&places), Some("Choose the folder"));
        places.pick(Path::new("/a & b"));
        let shown = |label: &gtk::Label| label.text() == "/a & b";
        assert!(places.other.1.has(shown));
        assert!(matches!(places.chosen(), Ok(Where::Folder(path)) if path == Path::new("/a & b")));

        assert!(!places.login.is_visible());
        places.server.set_active(true);
        assert!(places.login.is_visible());
        assert_eq!(missing(&places), Some("Enter the address of the server"));
        places.address.set_text("cloud.example.com");
        assert_eq!(missing(&places), Some("Enter your name on the server"));
        places.user.set_text("me");
        assert_eq!(missing(&places), Some("Enter your password for the server"));
        places.password.set_text(" secret ");
        let Ok(Where::Server {
            address,
            user,
            password,
        }) = places.chosen()
        else {
            panic!("no server");
        };
        assert_eq!(
            [address, user, password],
            ["cloud.example.com", "me", " secret "]
        );
    });
}

#[test]
fn a_dialog_that_is_closed_too_early_leaves_sync_off() {
    run_on_gtk_thread(|| {
        let (ctx, here, shared) = (test_ctx([]), Machine::new(&[]), temp_dir());
        ctx.open();
        let control = control_of(&here);
        let (dialog, _) = open(&ctx, &control, true, &shared);
        dialog.press("Turn On Sync");
        dialog.force_close();
        let files = || std::fs::read_dir(shared.join("DeepWork Sync")).map_or(0, |f| f.count());
        wait_for(|| files() > 0);
        wait_for(|| control.state() == SyncState::Off && !here.memory().exists());
        assert!(ctx.window.visible_dialog().is_none());
    });
}
