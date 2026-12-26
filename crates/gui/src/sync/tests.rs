use deepwork_core::sync::OtherHistory;
use deepwork_core::testing::{Machine, temp_dir};

use super::*;
use crate::util::tests::{pump_events, run_on_gtk_thread, wait_for};

pub(crate) fn control_of(machine: &Machine) -> Rc<SyncControl> {
    SyncControl::with(machine.client(), Some(machine.memory()))
}

pub(crate) fn link(control: &SyncControl) -> Rc<Link> {
    match control.state() {
        SyncState::On(link) => link,
        other => panic!("{other:?}"),
    }
}

/// Has it say that it's connected with computers that counted this.
pub(crate) fn sync_with(control: &SyncControl, others: Vec<OtherHistory>) {
    show(control, None, others);
}

/// Has it say that this is how it went.
pub(crate) fn sync_reports(control: &SyncControl, report: Report) {
    show(control, Some(report), vec![]);
}

fn show(control: &SyncControl, report: Option<Report>, others: Vec<OtherHistory>) {
    control.set(SyncState::On(Rc::new(Link {
        place: PlaceConfig::Folder {
            path: "/sync".into(),
        },
        code: SyncCode::random(),
        computer: Computer::this(),
        shares_sessions: true,
        report,
        histories: others.into(),
    })));
}

/// Runs a task to its end.
#[track_caller]
pub(crate) fn finish<T: 'static>(task: impl Future<Output = T> + 'static) -> T {
    let result: Rc<RefCell<Option<T>>> = Rc::default();
    spawn(with!([result], async move {
        let value = task.await;
        result.replace(Some(value));
    }));
    wait_for(|| result.borrow().is_some());
    result.take().unwrap()
}

#[test]
fn an_app_exchanges_blocks_with_another_computer() {
    run_on_gtk_thread(|| {
        let shared = temp_dir();
        let (here, there) = (Machine::new(&["Social"]), Machine::new(&["News"]));
        let control = control_of(&here);
        let news = Rc::new(std::cell::Cell::new(0));
        control.connect_changed(with!([news], move || news.set(news.get() + 1)));
        control.start();
        assert_eq!((control.state(), news.get()), (SyncState::Off, 0));

        let place = Where::Folder(shared.to_path_buf());
        let set_up = with!([control], async move { control.set_up(place, None).await });
        assert_eq!(finish(set_up), Ok(()));
        let others = || {
            link(&control)
                .report
                .as_ref()
                .map(|report| report.others.len())
        };
        wait_for(|| others() == Some(0));
        let before = news.get();
        // It started already.
        control.start();
        assert!(before >= 2 && news.get() == before);

        there.sync(&*shared, Some(link(&control).code.clone()));
        assert_eq!(there.blocks(), ["News", "Social"]);
        let hurry = with!([control], async move { control.hurry().await });
        assert_eq!(finish(hurry).unwrap().others.len(), 1);
        wait_for(|| others() == Some(1));
        assert_eq!(here.blocks(), ["News", "Social"]);

        control.share_sessions(false);
        wait_for(|| !link(&control).shares_sessions);

        let report = link(&control).report.clone().unwrap();
        let other = report.others[0].computer.clone();
        let forget = with!([control], async move { control.forget(other).await });
        assert_eq!(finish(forget), Ok(()));
        wait_for(|| others() == Some(0));

        let turn_off = with!([control], async move { control.turn_off().await });
        assert_eq!(finish(turn_off), Ok(()));
        pump_events();
        assert_eq!(control.state(), SyncState::Off);
        assert!(!here.memory().exists());
        assert_eq!(here.blocks(), ["News", "Social"]);
    });
}

#[test]
fn an_app_says_why_it_cannot_sync() {
    run_on_gtk_thread(|| {
        let (shared, here) = (temp_dir(), Machine::new(&[]));
        let place = Where::Folder(shared.to_path_buf());
        let engine = sync::set_up(&here.memory(), place, None).unwrap();
        // `deepworkctl` does it at the moment.
        let control = control_of(&here);
        control.start();
        let is_failed =
            |why: &str| matches!(control.state(), SyncState::Failed(e) if e.contains(why));
        assert!(is_failed("syncing already"));
        drop(engine);
        control.start();
        assert!(matches!(control.state(), SyncState::On(_)));
        drop(control);

        // The thread may still be at it.
        wait_for(|| matches!(Engine::open(&here.memory()), Ok(Some(_))));
        std::fs::write(here.memory(), "{").unwrap();
        let control = control_of(&here);
        control.start();
        assert!(matches!(control.state(), SyncState::Failed(_)));
        let turn_off = with!([control], async move { control.turn_off().await });
        assert_eq!(finish(turn_off), Ok(()));
        assert_eq!(control.state(), SyncState::Off);
    });
}

#[test]
fn an_app_of_another_service_leaves_sync_alone() {
    run_on_gtk_thread(|| {
        let control = SyncControl::new(Client::new("/nonexistent"));
        control.start();
        assert_eq!(control.state(), SyncState::Unavailable);
        let place = Where::Folder("/nonexistent".into());
        let set_up = with!([control], async move { control.set_up(place, None).await });
        assert!(finish(set_up).is_err());
    });
}
