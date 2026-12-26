use std::fs;

use deepwork_core::protocol::{ExtensionStatus, Status};

use super::*;
use crate::util::tests::{Find, assert_controls_exposed, pump_events, run_on_gtk_thread};
use crate::window::tests::test_ctx;

#[test]
fn finds_the_folder_of_the_installed_program() {
    let root = std::env::temp_dir().join(format!("deepwork-extension-{}", std::process::id()));
    for (exe, folder) in [
        (
            "linux/bin/deepwork",
            "linux/share/deepwork/browser-extension",
        ),
        ("windows/deepwork.exe", "windows/browser-extension"),
    ] {
        let (exe, folder) = (root.join(exe), root.join(folder));
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(installed_folder(&exe, CHROMIUM_FOLDER), None);
        fs::write(folder.join("manifest.json"), "{}").unwrap();
        assert_eq!(installed_folder(&exe, CHROMIUM_FOLDER), Some(folder));
        assert_eq!(installed_folder(&exe, FIREFOX_FOLDER), None);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn each_browser_gets_its_own_folder() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let (dialog, first) = build(&ctx, |name| Some(Path::new("/x & y").join(name)));
        present_dialog_with_focus(&dialog, &ctx.window, Some(&first));
        pump_events();
        assert_controls_exposed(dialog.upcast_ref());
        let folder = Path::new("/x & y");
        for (title, path) in [
            (
                "3. Choose “Load unpacked” and select this folder",
                folder.join("browser-extension"),
            ),
            (
                "2. Choose “Load Temporary Add-on” and select this file",
                folder
                    .join("browser-extension-firefox")
                    .join("manifest.json"),
            ),
        ] {
            // The row's own subtitle has markup or not, depending on libadwaita.
            let row: adw::ActionRow = dialog.titled(title);
            let path = path.to_string_lossy();
            assert!(row.has(|l: &gtk::Label| l.text() == *path), "{path}");
        }
        first.emit_clicked();
        assert_eq!(first.label().unwrap(), "Copied");
    });
}

#[test]
fn says_when_the_extension_connects_or_is_missing() {
    run_on_gtk_thread(|| {
        let ctx = test_ctx([]);
        let (dialog, _) = build(&ctx, |_| None);
        dialog.present(Some(&ctx.window));
        pump_events();
        let missing = |row: &adw::ActionRow| row.title().contains("is missing");
        assert_eq!(dialog.all().iter().filter(|row| missing(row)).count(), 2);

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
