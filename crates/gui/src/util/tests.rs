use adw::prelude::*;
use gtk::gdk;

/// Whether widget tests can run: on Linux only with an X11 or Wayland display,
/// elsewhere always.
pub(crate) fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Run a GTK4/libadwaita widget test on a single dedicated GTK main thread so
/// multiple GTK tests in the same binary never panic with "Attempted to
/// initialize GTK from two different threads".
pub(crate) fn run_on_gtk_thread(f: impl FnOnce() + Send + 'static) {
    use std::sync::{LazyLock, mpsc};

    type Job = Box<dyn FnOnce() + Send>;
    type Message = (Job, mpsc::Sender<std::thread::Result<()>>);
    static TX: LazyLock<mpsc::Sender<Message>> = LazyLock::new(|| {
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
    TX.send((Box::new(f), done_tx))
        .expect("GTK test thread exited");
    if let Err(payload) = done_rx.recv().expect("GTK test thread dropped response") {
        std::panic::resume_unwind(payload);
    }
}

/// Assert that `widget`'s `Checked` state equals `expected`.
pub(crate) fn assert_checked_state(
    widget: &impl IsA<gtk::Widget>,
    expected: gtk::AccessibleTristate,
) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_state(accessible, gtk::AccessibleState::Checked),
        "expected AccessibleState::Checked to be set"
    );
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_state(
            accessible.to_glib_none().0,
            gtk::AccessibleState::Checked.into_glib(),
            expected.into_glib(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected Checked state: {}",
        err.unwrap_or_default()
    );
}

/// Assert that `widget`'s `Label` property equals `expected`.
pub(crate) fn assert_accessible_label(widget: &impl IsA<gtk::Widget>, expected: &str) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::Label),
        "expected AccessibleProperty::Label to be set"
    );
    let expected_c = std::ffi::CString::new(expected).expect("label without interior NUL");
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::Label.into_glib(),
            expected_c.as_ptr(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected accessible label: {}",
        err.unwrap_or_default()
    );
}

/// Assert that `widget`'s `Level` property equals `expected`.
pub(crate) fn assert_accessible_level(widget: &impl IsA<gtk::Widget>, expected: i32) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::Level),
        "expected AccessibleProperty::Level to be set"
    );
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::Level.into_glib(),
            expected,
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected accessible level: {}",
        err.unwrap_or_default()
    );
}

/// Assert that `widget`'s `ValueText` property equals `expected`.
pub(crate) fn assert_accessible_value_text(widget: &impl IsA<gtk::Widget>, expected: &str) {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::ValueText),
        "expected AccessibleProperty::ValueText to be set"
    );
    let expected_c = std::ffi::CString::new(expected).expect("value text without interior NUL");
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::ValueText.into_glib(),
            expected_c.as_ptr(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(
        err.is_none(),
        "unexpected accessible value text: {}",
        err.unwrap_or_default()
    );
}

pub(crate) fn pump_events() {
    let ctx = gtk::glib::MainContext::default();
    while ctx.iteration(false) {}
}
