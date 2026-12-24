use super::*;

#[test]
fn validate_protect_date_rejects_past_and_unlocked() {
    let now = 1_700_000_000.0;
    assert_eq!(
        validate_protect_date(now - 1.0, now, LockKind::Strict),
        Err("Pick a date in the future")
    );
    assert_eq!(
        validate_protect_date(now, now, LockKind::Strict),
        Err("Pick a date in the future")
    );
    assert_eq!(
        validate_protect_date(now + 3600.0, now, LockKind::None),
        Err("Choose a lock type first")
    );
    assert_eq!(
        validate_protect_date(now + 3600.0, now, LockKind::Strict),
        Ok(())
    );
    assert_eq!(
        validate_protect_date(now + MAX_PROTECT_SECONDS, now, LockKind::Strict),
        Ok(())
    );
    assert_eq!(
        validate_protect_date(now + MAX_PROTECT_SECONDS + 1.0, now, LockKind::Strict),
        Err("Protection date can be at most 90 days from now")
    );
}

#[test]
fn initial_protect_date_prefers_future_timestamp_or_tomorrow() {
    let now = deepwork_core::now();
    let future = now + 10.0 * 86_400.0;
    let expected_future = glib::DateTime::from_unix_local(future as i64).unwrap();
    let resolved = initial_protect_date(future, now).unwrap();
    assert_eq!(
        (resolved.year(), resolved.month(), resolved.day_of_month()),
        (
            expected_future.year(),
            expected_future.month(),
            expected_future.day_of_month()
        )
    );

    let expected_tomorrow = glib::DateTime::now_local().unwrap().add_days(1).unwrap();
    let fallback = initial_protect_date(0.0, now).unwrap();
    assert_eq!(
        (fallback.year(), fallback.month(), fallback.day_of_month()),
        (
            expected_tomorrow.year(),
            expected_tomorrow.month(),
            expected_tomorrow.day_of_month()
        )
    );
}

#[test]
fn confirm_hardcore_cancel_restores_trigger_focus() {
    if !crate::util::tests::has_display() {
        return;
    }
    crate::util::tests::run_on_gtk_thread(|| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }
        let (_app, _store, ctx) = crate::window::tests::build_test_ctx(vec![]);
        let trigger = gtk::Button::with_label("Save");
        ctx.window.set_content(Some(&trigger));
        ctx.window.present();
        crate::util::tests::pump_events();

        assert!(trigger.grab_focus());
        crate::util::tests::pump_events();

        let cfg = deepwork_core::model::BlockConfig {
            name: "Hardcore Block".into(),
            lock: LockKind::Hardcore,
            ..Default::default()
        };
        let (ed, _) = Editor::new(&ctx, None, cfg.clone(), &cfg, None, true);
        let confirmed = Rc::new(Cell::new(false));
        let confirmed_cb = confirmed.clone();
        confirm_hardcore(&ed, move || confirmed_cb.set(true));
        crate::util::tests::pump_events();

        let dialog = ctx
            .window
            .visible_dialog()
            .expect("confirm_hardcore AlertDialog should be visible");
        dialog.force_close();
        crate::util::tests::pump_events();

        assert!(!confirmed.get());
        assert!(
            crate::util::has_focus_within(&trigger),
            "canceling confirm_hardcore should restore focus to the trigger control"
        );
        ctx.window.close();
        crate::util::tests::pump_events();
    });
}
