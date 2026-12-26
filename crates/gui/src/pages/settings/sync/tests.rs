use deepwork_core::sync::{Problem, Report, SyncCode, Where};
use deepwork_core::testing::{Machine, stop_clock, temp_dir};

use super::*;
use crate::sync::tests::{control_of, finish, link};
use crate::util::tests::{Find, assert_accessible_label, assert_controls_exposed};
use crate::util::tests::{run_on_gtk_thread, wait_for};
use crate::window::tests::test_ctx;

const NOW: f64 = 1_800_000_000.0;

fn computer(name: &str, os: &str) -> Computer {
    Computer {
        id: name.to_lowercase(),
        name: name.into(),
        os: os.into(),
        ..Computer::default()
    }
}

fn other(name: &str, seen_at: f64) -> OtherComputer {
    OtherComputer {
        computer: computer(name, "linux"),
        seen_at,
    }
}

fn link_with(report: Option<Report>) -> Link {
    Link {
        place: PlaceConfig::Folder {
            path: "/sync".into(),
        },
        code: SyncCode::random(),
        computer: computer("Desk", "windows"),
        shares_sessions: true,
        report,
        histories: Default::default(),
    }
}

#[test]
fn the_state_in_words() {
    let says = |report: Option<Report>| {
        let Summary { title, detail, .. } = summary(&link_with(report));
        (title, detail)
    };
    assert_eq!(says(None).0, "Looking for your other computers…");
    let mut report = Report::default();
    assert_eq!(
        says(Some(report.clone())).0,
        "Ready for your other computers"
    );
    report.others = vec![other("Laptop", NOW), other("Office", NOW)];
    let (title, detail) = says(Some(report.clone()));
    assert_eq!(
        (title, &detail[..]),
        ("Up to date", "With Laptop and Office")
    );
    report.is_joining = true;
    assert_eq!(
        says(Some(report.clone())).0,
        "Waiting for your other computer"
    );
    report.problem = Some(Problem::Place("The folder isn't there".into()));
    let (title, detail) = says(Some(report));
    assert_eq!(
        (title, &detail[..]),
        ("Not syncing right now", "The folder isn't there")
    );
}

#[test]
fn when_a_computer_was_there() {
    stop_clock(NOW);
    for (seconds, text) in [
        (0.0, "Linux · connected"),
        (3600.0, "Linux · connected"),
        (-60.0, "Linux · connected"),
        (4.0 * 3600.0, "Linux · last seen 04:00"),
        (3.0 * 86_400.0, "Linux · last seen Tue 08:00"),
    ] {
        assert_eq!(describe(&other("Laptop", NOW - seconds), NOW), text);
    }
}

#[test]
fn the_tab_follows_the_sync() {
    run_on_gtk_thread(|| {
        let (ctx, shared) = (test_ctx([]), temp_dir());
        let (here, there) = (Machine::new(&["Social"]), Machine::new(&["News"]));
        let control = control_of(&here);
        let section = SyncSection::new(&ctx, &control);
        ctx.window.set_content(Some(section.widget()));
        ctx.open();
        let page = section.widget();
        assert_controls_exposed(page.upcast_ref());
        assert!(section.off.is_visible() && !section.on.is_visible());

        // From the command line.
        let place = Where::Folder(shared.to_path_buf());
        drop(deepwork_core::sync::set_up(&here.memory(), place, None).unwrap());
        control.start();
        assert!(!section.off.is_visible() && section.on.is_visible());
        wait_for(|| section.status.title() == "Ready for your other computers");
        assert_eq!(section.computers.keys(), [""]);
        assert!(!section.waiting.is_visible());
        assert_eq!(section.place.title(), "Folder");
        assert_controls_exposed(page.upcast_ref());

        there.sync(&*shared, Some(link(&control).code.clone()));
        page.press("Sync Now");
        assert!(!section.sync_now.is_sensitive());
        wait_for(|| section.sync_now.is_sensitive());
        wait_for(|| section.status.title() == "Up to date");
        assert_eq!(section.computers.keys().len(), 2);

        section.sessions.set_active(false);
        wait_for(|| !link(&control).shares_sessions);
        assert!(!section.sessions.is_active());

        page.press("Add Computer…");
        assert_eq!(ctx.dialog().title(), "Add Another Computer");
        ctx.dialog().force_close();
        wait_for(|| ctx.window.visible_dialog().is_none());

        let report = link(&control).report.clone().unwrap();
        let Computer { id, name, .. } = &report.others[0].computer;
        let remove: gtk::Button = section.computers.row(id).control("remove");
        assert_accessible_label(&remove, &format!("Remove the computer {name}"));
        remove.emit_clicked();
        ctx.alert(&format!("Remove “{name}”?")).press("Remove");
        wait_for(|| section.computers.keys().len() == 1);

        let turn_off = section.turn_off.clone();
        turn_off.emit_clicked();
        assert!(!turn_off.is_sensitive());
        ctx.alert("Turn off sync?").press("Cancel");
        wait_for(|| turn_off.is_sensitive());
        turn_off.emit_clicked();
        ctx.alert("Turn off sync?").press("Turn Off");
        wait_for(|| section.off.is_visible() && turn_off.is_sensitive());
        assert!(!here.memory().exists());
        assert_eq!(here.blocks(), ["News", "Social"]);
    });
}

#[test]
fn changes_that_wait_are_listed() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let section = SyncSection::new(&ctx, &ctx.sync);
        assert!(!section.off.is_sensitive());
        let waiting = |text: &str, is_impossible| Waiting {
            text: text.into(),
            is_impossible,
        };
        let changes = [waiting("“R&D” is locked", false), waiting("No", true)];
        let report = Report {
            waiting: changes.to_vec(),
            ..Report::default()
        };
        section.show(&link_with(Some(report)));
        assert!(section.waiting.get_visible());
        let rows: Vec<adw::ActionRow> = section.waiting_list.all();
        let texts: Vec<_> = rows
            .iter()
            .map(|r| (r.title(), r.subtitle().unwrap()))
            .collect();
        assert_eq!(texts[0], ("“R&amp;D” is locked".into(), "".into()));
        assert_eq!(
            texts[1],
            ("No".into(), "Not possible on this computer".into())
        );
        section.show(&link_with(Some(Report::default())));
        assert!(!section.waiting.get_visible());
    });
}

#[test]
fn a_sync_that_does_not_start_can_be_turned_off() {
    run_on_gtk_thread(|| {
        let (ctx, here) = (test_ctx([]), Machine::new(&[]));
        std::fs::write(here.memory(), "{").unwrap();
        let control = control_of(&here);
        let section = SyncSection::new(&ctx, &control);
        control.start();
        assert!(section.failed.is_visible());
        section.failed.press("Try Again");
        assert!(section.failed.is_visible());
        section.failed.press("Turn Off…");
        ctx.alert("Turn off sync?").press("Turn Off");
        wait_for(|| section.off.is_visible());
        assert!(!here.memory().exists() && !section.failed.is_visible());
        finish(async move { control.turn_off().await }).unwrap();
    });
}
