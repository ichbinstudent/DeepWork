use super::row_key;
use adw::prelude::*;
use gtk::glib::translate::{FromGlibPtrFull, IntoGlib, ToGlibPtr};
use gtk::{AccessibleRole, gdk};
use std::cell::RefCell;
use std::sync::{LazyLock, mpsc};

/// Finds widgets below a widget, or the widget itself. What has to be there is
/// returned; the methods called `find_…` return an option.
pub(crate) trait Find: IsA<gtk::Widget> {
    fn all<W: IsA<gtk::Widget>>(&self) -> Vec<W> {
        let itself = self.upcast_ref::<gtk::Widget>();
        let mut found: Vec<W> = itself.downcast_ref().cloned().into_iter().collect();
        let mut child = self.first_child();
        while let Some(c) = child {
            found.extend(c.all::<W>());
            child = c.next_sibling();
        }
        found
    }

    fn find<W: IsA<gtk::Widget>>(&self, test: impl Fn(&W) -> bool) -> Option<W> {
        self.all().into_iter().find(test)
    }

    #[track_caller]
    fn get<W: IsA<gtk::Widget>>(&self, test: impl Fn(&W) -> bool) -> W {
        let found = self.find(test);
        found.unwrap_or_else(|| panic!("this {} is missing", W::static_type()))
    }

    fn has<W: IsA<gtk::Widget>>(&self, test: impl Fn(&W) -> bool) -> bool {
        self.find(test).is_some()
    }

    fn has_icon(&self, name: &str) -> bool {
        self.has(|i: &gtk::Image| i.icon_name().as_deref() == Some(name))
    }

    fn find_button(&self, label: &str) -> Option<gtk::Button> {
        self.find(|b: &gtk::Button| b.label().as_deref() == Some(label))
    }

    #[track_caller]
    fn button(&self, label: &str) -> gtk::Button {
        let found = self.find_button(label);
        found.unwrap_or_else(|| panic!("no button {label:?}"))
    }

    fn find_row(&self, key: &str) -> Option<gtk::ListBoxRow> {
        self.find(|r| row_key(r).as_deref() == Some(key))
    }

    #[track_caller]
    fn row(&self, key: &str) -> gtk::ListBoxRow {
        let found = self.find_row(key);
        found.unwrap_or_else(|| panic!("no row {key:?}"))
    }

    fn find_control<W: IsA<gtk::Widget>>(&self, name: &str) -> Option<W> {
        self.find(|w: &W| w.as_ref().widget_name().strip_prefix("dw-ctrl:") == Some(name))
    }

    #[track_caller]
    fn control<W: IsA<gtk::Widget>>(&self, name: &str) -> W {
        let found = self.find_control(name);
        found.unwrap_or_else(|| panic!("no control {name:?}"))
    }

    fn find_titled<W: IsA<adw::PreferencesRow> + IsA<gtk::Widget>>(
        &self,
        title: &str,
    ) -> Option<W> {
        self.find(|r: &W| r.title() == title)
    }

    #[track_caller]
    fn titled<W: IsA<adw::PreferencesRow> + IsA<gtk::Widget>>(&self, title: &str) -> W {
        let found = self.find_titled(title);
        found.unwrap_or_else(|| panic!("no row with the title {title:?}"))
    }

    fn find_group(&self, prefix: &str) -> Option<adw::PreferencesGroup> {
        self.find(|g: &adw::PreferencesGroup| g.title().starts_with(prefix))
    }

    #[track_caller]
    fn group(&self, prefix: &str) -> adw::PreferencesGroup {
        let found = self.find_group(prefix);
        found.unwrap_or_else(|| panic!("no group {prefix:?}"))
    }

    /// The only widget of a type, or the first one.
    #[track_caller]
    fn only<W: IsA<gtk::Widget>>(&self) -> W {
        self.get(|_| true)
    }

    #[track_caller]
    fn with_class<W: IsA<gtk::Widget>>(&self, class: &str) -> W {
        self.get(|w: &W| w.has_css_class(class))
    }

    fn says(&self, text: &str) -> bool {
        self.has(|l: &gtk::Label| l.label() == text)
    }

    #[track_caller]
    fn press(&self, label: &str) {
        self.button(label).emit_clicked();
    }

    /// Press the button that removes the row with this key.
    #[track_caller]
    fn remove_row(&self, key: &str) {
        self.row(key)
            .control::<gtk::Button>("remove")
            .emit_clicked();
    }

    /// The keys of all rows.
    fn keys(&self) -> Vec<String> {
        self.all().iter().filter_map(row_key).collect()
    }

    /// The box to tick in the row with this title.
    #[track_caller]
    fn check(&self, title: &str) -> gtk::CheckButton {
        let row: adw::ActionRow = self.titled(title);
        row.activatable_widget().and_downcast().unwrap()
    }

    fn relates(&self, relation: gtk::AccessibleRelation) -> bool {
        gtk::test_accessible_has_relation(self.upcast_ref::<gtk::Widget>(), relation)
    }

    #[track_caller]
    fn stack_page(&self, name: &str) -> gtk::Widget {
        let stacks = self.all::<gtk::Stack>();
        let page = stacks.iter().find_map(|s| s.child_by_name(name));
        page.unwrap_or_else(|| panic!("no page {name:?}"))
    }
}

impl<T: IsA<gtk::Widget>> Find for T {}

/// Run a GTK4/libadwaita widget test on a single dedicated GTK main thread so
/// multiple GTK tests in the same binary never panic with "Attempted to
/// initialize GTK from two different threads".
///
/// Passes without running anything if there is no display, unless `DEEPWORK_TEST_DISPLAY`
/// says that there is one (`.github/scripts/with-display.sh`).
pub(crate) fn run_on_gtk_thread(f: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    type Message = (Job, mpsc::Sender<Result<(), String>>);
    thread_local! {
        static PANIC: RefCell<String> = RefCell::default();
    }
    static TX: LazyLock<mpsc::Sender<Message>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel::<Message>();
        // Rust would count what this thread prints as output of the test that started it.
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            PANIC.set(panic.to_string());
            print(panic);
        }));
        std::thread::spawn(move || {
            let ok =
                gtk::init().is_ok() && gdk::Display::default().is_some() && adw::init().is_ok();
            if ok && let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_enable_animations(false);
            }
            while let Ok((job, done)) = rx.recv() {
                let must_run = std::env::var_os("DEEPWORK_TEST_DISPLAY").is_some();
                let run = std::panic::AssertUnwindSafe(|| {
                    assert!(ok || !must_run, "there is no display");
                    if ok {
                        job();
                    }
                });
                let res = std::panic::catch_unwind(run);
                deepwork_core::testing::start_clock();
                let _ = done.send(res.map_err(|_| PANIC.take()));
            }
        });
        tx
    });

    let (done_tx, done_rx) = mpsc::channel();
    TX.send((Box::new(f), done_tx)).unwrap();
    if let Err(panic) = done_rx.recv().unwrap() {
        panic!("{panic}");
    }
}

/// Assert that `widget`'s `Checked` state equals `expected`.
pub(crate) fn assert_checked_state(
    widget: &impl IsA<gtk::Widget>,
    expected: gtk::AccessibleTristate,
) {
    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(gtk::test_accessible_has_state(
        accessible,
        gtk::AccessibleState::Checked
    ));
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_state(
            accessible.to_glib_none().0,
            gtk::AccessibleState::Checked.into_glib(),
            expected.into_glib(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(err.is_none(), "{}", err.unwrap_or_default());
}

/// What's wrong with `widget`'s `Label` property if it isn't `expected`.
fn wrong_accessible_label(widget: &gtk::Widget, expected: &str) -> Option<gtk::glib::GString> {
    let accessible = widget.upcast_ref::<gtk::Accessible>();
    let expected = std::ffi::CString::new(expected).unwrap();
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
    assert!(gtk::test_accessible_has_property(
        accessible,
        gtk::AccessibleProperty::Label
    ));
    let err = wrong_accessible_label(widget, expected);
    assert!(err.is_none(), "{}", err.unwrap_or_default());
    assert!(
        !gtk::test_accessible_has_relation(accessible, gtk::AccessibleRelation::LabelledBy),
        "{expected:?}"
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
                    AccessibleRole::Presentation | AccessibleRole::None
                ));
        assert!(
            !(hidden && widget.is_focusable()),
            "{} {}",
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
                "{text:?} {} {}",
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
    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(gtk::test_accessible_has_property(
        accessible,
        gtk::AccessibleProperty::Level
    ));
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::Level.into_glib(),
            expected,
        );
        Option::from_glib_full(ptr)
    };
    assert!(err.is_none(), "{}", err.unwrap_or_default());
}

/// Assert that `widget`'s `ValueText` property equals `expected`.
pub(crate) fn assert_accessible_value_text(widget: &impl IsA<gtk::Widget>, expected: &str) {
    let accessible = widget
        .upcast_ref::<gtk::Widget>()
        .upcast_ref::<gtk::Accessible>();
    assert!(gtk::test_accessible_has_property(
        accessible,
        gtk::AccessibleProperty::ValueText
    ));
    let expected_c = std::ffi::CString::new(expected).unwrap();
    let err: Option<gtk::glib::GString> = unsafe {
        let ptr = gtk::ffi::gtk_test_accessible_check_property(
            accessible.to_glib_none().0,
            gtk::AccessibleProperty::ValueText.into_glib(),
            expected_c.as_ptr(),
        );
        Option::from_glib_full(ptr)
    };
    assert!(err.is_none(), "{}", err.unwrap_or_default());
}

pub(crate) fn pump_events() {
    let ctx = gtk::glib::MainContext::default();
    while ctx.iteration(false) {}
}

/// Work on the main loop until `done`.
#[track_caller]
pub(crate) fn wait_for(done: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 5, "waited in vain");
        pump_events();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Type into a row for new entries and confirm.
pub(crate) fn enter(row: &adw::EntryRow, text: &str) {
    row.set_text(text);
    row.emit_by_name::<()>("apply", &[]);
}

pub(crate) fn search(entry: &gtk::SearchEntry, text: &str) {
    entry.set_text(text);
    entry.emit_by_name::<()>("search-changed", &[]);
}

pub(crate) fn activate(row: &gtk::ListBoxRow) {
    let list = row.parent().and_downcast::<gtk::ListBox>().unwrap();
    list.emit_by_name::<()>("row-activated", &[row]);
}
