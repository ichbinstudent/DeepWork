use deepwork_core::testing::temp_dir;
use gtk::{gio, glib};

use super::*;

/// The result of a future that needs a main loop, but not GTK.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| context.block_on(future))
        .unwrap()
}

#[test]
fn reads_files_up_to_a_limit() {
    let dir = temp_dir();
    let read = |name: &str, size: usize| {
        std::fs::write(dir.join(name), vec![b'x'; size]).unwrap();
        block_on(read_file(&gio::File::for_path(dir.join(name)), 128 * 1024))
    };
    assert_eq!(read("empty", 0).unwrap(), b"");
    assert_eq!(
        read("just right", 128 * 1024).unwrap(),
        vec![b'x'; 128 * 1024]
    );
    let too_large = Err::<(), _>(ReadError::TooLarge(128 * 1024));
    for size in [128 * 1024 + 1, 640 * 1024] {
        let result = read("large", size).map(drop);
        assert_eq!(format!("{result:?}"), format!("{too_large:?}"));
    }
    let missing = gio::File::for_path(dir.join("missing"));
    assert!(matches!(
        block_on(read_file(&missing, 1024)),
        Err(ReadError::Io(_))
    ));
}

#[test]
fn writes_new_files_and_replaces_them() {
    let dir = temp_dir();
    let write = |name: &str, content: &str| {
        let file = gio::File::for_path(dir.join(name));
        assert!(name.ends_with(&file_name(&file)));
        block_on(write_file(&file, content.into()))
    };
    for content in ["{\"first\":1}\n", "{\"second\":2}\n"] {
        write("export.json", content).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("export.json")).unwrap(),
            content
        );
    }
    assert!(
        !write("no such folder/export.json", "{}")
            .unwrap_err()
            .message()
            .is_empty()
    );
}
