use deepwork_core::testing::temp_dir;

use super::*;

/// Files with the right sizes, but nothing in them.
pub fn fill(folder: &Path) {
    for file in &FILES {
        let created = std::fs::File::create(folder.join(file.name)).unwrap();
        created.set_len(file.size).unwrap();
    }
}

fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_model_is_there_once_all_its_files_are_complete() {
    let folder = temp_dir();
    assert!(!is_installed(&folder));
    fill(&folder);
    assert!(is_installed(&folder));
    let file = std::fs::File::create(folder.join(TOKENIZER_FILE)).unwrap();
    file.set_len(100).unwrap();
    assert!(!is_installed(&folder));
}

#[test]
fn deleting_leaves_files_of_others_alone() {
    let folder = temp_dir();
    let model = folder.join("model");
    std::fs::create_dir(&model).unwrap();
    fill(&model);
    std::fs::write(model.join("notes.txt"), "mine").unwrap();
    delete(&model).unwrap();
    assert_eq!(names(&model), ["notes.txt"]);
    std::fs::remove_file(model.join("notes.txt")).unwrap();
    // Deleting it again is fine, too.
    delete(&model).unwrap();
    assert!(!model.exists());
    delete(&model).unwrap();
}

#[test]
fn only_the_right_file_is_installed() {
    let folder = temp_dir();
    let part = folder.join("test.part");
    let file = ModelFile {
        name: "test",
        path: "",
        size: 3,
        // Of "abc".
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };
    std::fs::write(&part, "abd").unwrap();
    assert!(install(&file, &part, &folder).is_err());
    assert_eq!(names(&folder), ["test.part"]);
    std::fs::write(&part, "abc").unwrap();
    install(&file, &part, &folder).unwrap();
    assert_eq!(names(&folder), ["test"]);
}

#[test]
fn a_failed_download_says_why_and_leaves_nothing_behind() {
    let folder = temp_dir();
    // Nothing answers there, and only https is allowed.
    for source in ["https://127.0.0.1:9", "http://127.0.0.1:9", "file:///etc"] {
        let error = download(&folder, source, &Progress::default()).unwrap_err();
        assert!(error.starts_with("The download failed. curl: ("), "{error}");
        assert_eq!(names(&folder), Vec::<String>::new());
    }
}

#[test]
fn a_cancelled_download_leaves_nothing_behind() {
    let folder = temp_dir();
    let progress = Progress::default();
    progress.cancel();
    download(&folder, "https://127.0.0.1:9", &progress).unwrap_err();
    assert_eq!(names(&folder), Vec::<String>::new());

    let part = FILES[1].part_in(&folder);
    std::fs::write(&part, "half").unwrap();
    std::fs::write(folder.join("other"), "").unwrap();
    remove_parts(&folder);
    assert_eq!(names(&folder), ["other"]);
}
