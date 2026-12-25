use super::*;
use crate::util::tests::{pump_events, run_on_gtk_thread};

#[test]
fn protection_ends_within_ninety_days() {
    use LockKind::{None, Strict};
    let now = 1_700_000_000.0;
    let too_late = "Protection date can be at most 90 days from now";
    for (until, lock, expected) in [
        (-1.0, Strict, Err("Pick a date in the future")),
        (0.0, Strict, Err("Pick a date in the future")),
        (3600.0, None, Err("Choose a lock type first")),
        (3600.0, Strict, Ok(())),
        (MAX_PROTECT_SECONDS, Strict, Ok(())),
        (MAX_PROTECT_SECONDS + 1.0, Strict, Err(too_late)),
    ] {
        assert_eq!(
            validate_protect_date(now + until, now, lock),
            expected,
            "{until}"
        );
    }
}

#[test]
fn the_calendar_starts_with_the_date_in_use_or_tomorrow() {
    let now = deepwork_core::now();
    let date = |time: glib::DateTime| time.ymd();
    let later = now + 10.0 * 86_400.0;
    let expected = glib::DateTime::from_unix_local(later as i64).unwrap();
    assert_eq!(
        date(initial_protect_date(later, now).unwrap()),
        date(expected)
    );
    let tomorrow = glib::DateTime::now_local().unwrap().add_days(1).unwrap();
    assert_eq!(
        date(initial_protect_date(0.0, now).unwrap()),
        date(tomorrow)
    );
}

#[test]
fn hardcore_is_confirmed_once() {
    use LockKind::{Hardcore, None, Strict};
    for (lock, original, expected) in [
        (Hardcore, None, true),
        (Hardcore, Strict, true),
        (Hardcore, Hardcore, false),
        (Strict, None, false),
    ] {
        assert_eq!(
            needs_hardcore_confirm(lock, original),
            expected,
            "{lock:?}, {original:?}"
        );
    }
}

#[test]
fn confirm_hardcore_cancel_restores_trigger_focus() {
    run_on_gtk_thread(|| {
        let ctx = crate::window::tests::test_ctx([]);
        let trigger = gtk::Button::with_label("Save");
        ctx.window.set_content(Some(&trigger));
        ctx.window.present();
        pump_events();

        assert!(trigger.grab_focus());
        pump_events();

        let cfg = make!(deepwork_core::model::BlockConfig, name: "Hardcore Block", lock: LockKind::Hardcore);
        let (ed, _) = Editor::new(&ctx, None, cfg.clone(), &cfg, None, true);
        let confirmed =
            glib::MainContext::default().spawn_local(async move { confirm_hardcore(&ed).await });
        pump_events();
        ctx.dialog().force_close();
        pump_events();
        assert!(!crate::util::block_on(confirmed).unwrap());
        assert!(crate::util::has_focus_within(&trigger));
        ctx.window.close();
        pump_events();
    });
}
