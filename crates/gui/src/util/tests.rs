use super::*;

/// Run a GTK4/libadwaita widget test on a single dedicated GTK main thread so
/// multiple GTK tests in the same binary never panic with "Attempted to
/// initialize GTK from two different threads".
pub(crate) fn run_on_gtk_thread(f: impl FnOnce() + Send + 'static) {
    use std::sync::{OnceLock, mpsc};

    type Job = Box<dyn FnOnce() + Send>;
    type Message = (Job, mpsc::Sender<std::thread::Result<()>>);
    static TX: OnceLock<mpsc::Sender<Message>> = OnceLock::new();

    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Message>();
        std::thread::spawn(move || {
            let ok =
                gtk::init().is_ok() && gdk::Display::default().is_some() && adw::init().is_ok();
            while let Ok((job, done)) = rx.recv() {
                let res = if ok {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                } else {
                    Ok(())
                };
                let _ = done.send(res);
            }
        });
        tx
    });

    let (done_tx, done_rx) = mpsc::channel();
    tx.send((Box::new(f), done_tx))
        .expect("GTK test thread exited");
    if let Err(payload) = done_rx.recv().expect("GTK test thread dropped response") {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn form_error_lifecycle_and_delegates() {
    run_on_gtk_thread(|| {
        // 1. adw::EntryRow resolves internal gtk::Text delegate and auto-clears on edit.
        let entry_row = adw::EntryRow::builder().title("Website").build();
        let entry_err = FormError::new(&entry_row);
        assert!(!entry_err.widget().is_visible());
        assert!(!entry_row.has_css_class("error"));

        let entry_targets = accessibility_targets(entry_row.upcast_ref());
        assert!(
            entry_targets.len() >= 2,
            "adw::EntryRow should expose its internal gtk::Text delegate"
        );
        assert!(
            entry_targets.iter().any(|w| w.is::<gtk::Text>()),
            "adw::EntryRow delegate should be a gtk::Text"
        );

        entry_err.clear_on_changed(&entry_row);
        entry_err.set("Not a valid website");
        assert!(entry_err.widget().is_visible());
        assert!(entry_err.is_showing("Not a valid website"));
        assert!(entry_row.has_css_class("error"));

        // Verify icon prefix and label text inside the inline error container.
        let icon = entry_err
            .widget()
            .first_child()
            .and_then(|w| w.downcast::<gtk::Image>().ok())
            .expect("error container starts with dialog-error-symbolic image");
        assert_eq!(icon.icon_name().as_deref(), Some("dialog-error-symbolic"));
        assert_eq!(icon.accessible_role(), gtk::AccessibleRole::Presentation);

        let label = icon
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Label>().ok())
            .expect("error label follows icon");
        assert_eq!(label.label(), "Not a valid website");

        // Editing the text automatically clears the error.
        entry_row.set_text("example.com");
        assert!(!entry_err.widget().is_visible());
        assert!(!entry_row.has_css_class("error"));
        assert_eq!(label.label(), "");

        // 2. adw::PasswordEntryRow resolves internal gtk::Text delegate.
        let pw_row = adw::PasswordEntryRow::builder().title("Password").build();
        let pw_targets = accessibility_targets(pw_row.upcast_ref());
        assert!(
            pw_targets.iter().any(|w| w.is::<gtk::Text>()),
            "adw::PasswordEntryRow delegate should be a gtk::Text"
        );
        let pw_err = FormError::new(&pw_row);
        pw_err.set("Wrong password");
        assert!(pw_row.has_css_class("error"));
        assert!(pw_err.is_showing("Wrong password"));
        pw_err.clear();
        assert!(!pw_row.has_css_class("error"));
        assert!(!pw_err.widget().is_visible());

        // 3. gtk::Entry resolves internal gtk::Text delegate.
        let entry = gtk::Entry::new();
        let gtk_entry_targets = accessibility_targets(entry.upcast_ref());
        assert!(
            gtk_entry_targets.iter().any(|w| w.is::<gtk::Text>()),
            "gtk::Entry delegate should be a gtk::Text"
        );

        // 4. FormError::unbound + set_for switches targets cleanly across adw::SwitchRow controls.
        let doh = adw::SwitchRow::builder()
            .title("Block encrypted DNS")
            .build();
        let filter = adw::SwitchRow::builder()
            .title("Filter all web traffic")
            .build();
        let switch_targets = accessibility_targets(doh.upcast_ref());
        assert!(
            switch_targets.iter().any(|w| w.is::<gtk::Switch>()),
            "adw::SwitchRow should expose its internal gtk::Switch"
        );

        let group_err = FormError::unbound();
        group_err.set_for(&doh, "A locked block prevents changing this setting");
        assert!(doh.has_css_class("error"));
        assert!(!filter.has_css_class("error"));
        assert!(group_err.is_showing("A locked block prevents changing this setting"));

        group_err.set_for(&filter, "Refused by service");
        assert!(!doh.has_css_class("error"));
        assert!(filter.has_css_class("error"));
        assert!(group_err.is_showing("Refused by service"));

        group_err.clear();
        assert!(!filter.has_css_class("error"));
        assert!(!group_err.widget().is_visible());

        // 5. gtk::Calendar target works directly.
        let cal = gtk::Calendar::new();
        let cal_err = FormError::new(&cal);
        cal_err.set("Pick a date in the future");
        assert!(cal.has_css_class("error"));
        assert!(cal_err.is_showing("Pick a date in the future"));
        cal_err.clear();
        assert!(!cal.has_css_class("error"));
        assert!(!cal_err.widget().is_visible());
    });
}

#[test]
fn block_summary_omits_lock_for_none() {
    let cfg = BlockConfig {
        websites: vec!["example.com".into()],
        lock: LockKind::None,
        ..Default::default()
    };
    let summary = block_summary(&cfg);
    assert_eq!(summary, "1 website");
    assert!(!summary.contains("Lock:"));
}

#[test]
fn block_summary_includes_lock_label_for_all_locked_kinds() {
    for lock in LockKind::ALL {
        let cfg = BlockConfig {
            websites: vec!["example.com".into()],
            lock,
            ..Default::default()
        };
        let summary = block_summary(&cfg);
        if lock == LockKind::None {
            assert!(!summary.contains("Lock:"));
        } else {
            assert!(
                summary.ends_with(&format!(" · Lock: {}", lock.label())),
                "unexpected summary for {lock:?}: {summary}"
            );
        }
    }
}

#[test]
fn block_summary_empty_locked_block_keeps_empty_and_lock() {
    let cfg = BlockConfig {
        lock: LockKind::Strict,
        ..Default::default()
    };
    assert_eq!(block_summary(&cfg), "Empty · Lock: Strict");
}
