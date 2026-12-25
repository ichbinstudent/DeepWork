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

/// What's wrong with `widget`'s `Label` property if it isn't `expected`.
fn wrong_accessible_label(widget: &gtk::Widget, expected: &str) -> Option<gtk::glib::GString> {
    use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};

    let accessible = widget.upcast_ref::<gtk::Accessible>();
    let expected = std::ffi::CString::new(expected).expect("label without interior NUL");
    unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::Label.into_glib(),
            expected.as_ptr(),
        );
        Option::from_glib_full(ptr)
    }
}

/// Assert that `widget`'s `Label` property equals `expected`, and counts.
pub(crate) fn assert_accessible_label(widget: &impl IsA<gtk::Widget>, expected: &str) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let accessible = widget.upcast_ref::<gtk::Accessible>();
    assert!(
        gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::Label),
        "expected AccessibleProperty::Label to be set"
    );
    let err = wrong_accessible_label(widget, expected);
    assert!(
        err.is_none(),
        "unexpected accessible label: {}",
        err.unwrap_or_default()
    );
    assert!(
        !gtk::test_accessible_has_relation(accessible, gtk::AccessibleRelation::LabelledBy),
        "the LabelledBy relation wins over the label {expected:?}"
    );
}

/// Assert that assistive technologies can see every control within `root`, and
/// hear the names that buttons were given.
pub(crate) fn assert_controls_exposed(root: &gtk::Widget) {
    fn check(widget: &gtk::Widget, hidden: bool) {
        let accessible = widget.upcast_ref::<gtk::Accessible>();
        // The text and buttons in a field speak through the field around them.
        let part_of_field = widget.parent().is_some_and(|parent| {
            parent.is::<gtk::SpinButton>()
                || widget.is::<gtk::Text>() && parent.is::<gtk::Editable>()
        });
        let hidden = hidden
            || (!part_of_field
                && matches!(
                    accessible.accessible_role(),
                    gtk::AccessibleRole::Presentation | gtk::AccessibleRole::None
                ));
        assert!(
            !(hidden && widget.is_focusable()),
            "{} in {} can have the focus but is hidden from assistive technologies",
            widget.type_(),
            widget.parent().map_or("nothing", |p| p.type_().name())
        );
        let text = match widget.downcast_ref::<gtk::Button>() {
            Some(button) => button.label(),
            None => widget
                .downcast_ref::<gtk::CheckButton>()
                .and_then(|check| check.label()),
        };
        if (widget.is::<gtk::Button>() || widget.is::<gtk::CheckButton>())
            && gtk::test_accessible_has_property(accessible, gtk::AccessibleProperty::Label)
            && gtk::test_accessible_has_relation(accessible, gtk::AccessibleRelation::LabelledBy)
        {
            let err = wrong_accessible_label(widget, text.as_deref().unwrap_or_default());
            assert!(
                err.is_none(),
                "the text {text:?} wins over the name of a {}: {}",
                widget.type_(),
                err.unwrap_or_default()
            );
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            check(&c, hidden);
            child = c.next_sibling();
        }
    }
    check(root, false);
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
