use deepwork_core::protocol::{ExtensionStatus, Status};

use super::*;
use crate::util::tests::{Find, assert_controls_exposed, pump_events, run_on_gtk_thread};
use crate::window::tests::test_ctx;

#[test]
fn each_browser_gets_it_from_its_store() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        ctx.open();
        extension_setup(&ctx);
        pump_events();
        let dialog = ctx.dialog();
        assert_controls_exposed(dialog.upcast_ref());
        for page in [CHROME_WEB_STORE, FIREFOX_ADD_ONS] {
            assert!(dialog.has(|l: &gtk::Label| l.text() == page), "{page}");
        }
        let first = dialog.button("Copy");
        assert!(first.has_focus());
        first.emit_clicked();
        assert_eq!(first.label().unwrap(), "Copied");
    });
}

/// The browsers' connection to DeepWork only accepts the extension with this ID.
#[test]
fn the_page_in_the_store_is_the_one_of_our_extension() {
    let host = include_str!(
        "../../../../../extension/native-messaging/io.github.ichbinstudent.deepwork.chromium.json"
    );
    let (_, id) = CHROME_WEB_STORE.rsplit_once('/').unwrap();
    assert!(host.contains(&format!("chrome-extension://{id}/")), "{id}");
}

#[test]
fn says_when_the_extension_connects() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let (dialog, _) = build(&ctx);
        dialog.present(Some(&ctx.window));
        pump_events();

        let subtitle = || {
            let row: adw::ActionRow = dialog.titled("Browser extension");
            row.subtitle().unwrap()
        };
        assert!(subtitle().starts_with("Not connected"));
        let extension = make!(ExtensionStatus, connected: true, browsers: vec!["Firefox".into()]);
        let status = Status {
            extension,
            ..(*ctx.store.status().unwrap()).clone()
        };
        ctx.store.set_status(Ok(status), false);
        assert!(subtitle().starts_with("Connected (Firefox)"));
    });
}
