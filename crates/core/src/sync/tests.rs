use std::cmp::Ordering;
use std::fs;

use serde_json::{Value, json};

use super::crypt::{Unreadable, open, seal};
use super::file::{Seen, order, owner};
use super::merge::{Kind, join, merge, same};
use super::*;
use crate::testing::temp_dir;

mod history;
mod setup;
mod webdav;

const NOW: f64 = 1_800_000_000.0;

#[test]
fn a_code_survives_being_typed() {
    for _ in 0..50 {
        let code = SyncCode::random();
        let text = code.to_string();
        assert_eq!(text.len(), 35);
        assert_eq!(SyncCode::parse(&text).as_ref(), Ok(&code));
        let sloppy = text.to_lowercase().replace('-', " ");
        let sloppy = sloppy.replace('0', "o").replace('1', "l");
        assert_eq!(SyncCode::parse(&format!(" {sloppy}\n")), Ok(code));
    }
    assert!(!format!("{:?}", SyncCode::random()).contains('-'));
}

#[test]
fn a_typo_in_a_code_is_noticed() {
    let text = SyncCode::random().to_string();
    let first = if text.starts_with('A') { "B" } else { "A" };
    let wrong = format!("{first}{}", &text[1..]);
    assert_eq!(SyncCode::parse(&wrong), Err(BadCode::Typo));
    assert_eq!(SyncCode::parse(&text[1..]), Err(BadCode::Length(29)));
    assert_eq!(SyncCode::parse(""), Err(BadCode::Length(0)));
    let strange = format!("ü{}", &text[1..]);
    assert_eq!(SyncCode::parse(&strange), Err(BadCode::Typo));
}

#[test]
fn only_the_code_opens_a_file() {
    let (code, other) = (SyncCode::random(), SyncCode::random());
    let file = seal(&code, "me", b"Social");
    assert_eq!(open(&code, "me", &file).unwrap(), b"Social");
    assert!(!file.windows(6).any(|part| part == b"Social"));
    assert_ne!(file, seal(&code, "me", b"Social"), "same nonce");
    assert_eq!(open(&other, "me", &file), Err(Unreadable::OtherCode));
    // Under the name of another computer.
    assert_eq!(open(&code, "you", &file), Err(Unreadable::Broken));
    for i in 0..file.len() {
        let mut changed = file.clone();
        changed[i] ^= 1;
        assert!(open(&code, "me", &changed).is_err(), "byte {i}");
        assert!(open(&code, "me", &file[..i]).is_err(), "{i} bytes");
    }
}

#[test]
fn copies_of_files_are_ignored() {
    assert_eq!(owner("abcdefgh23456789.dwsync"), Some("abcdefgh23456789"));
    for name in [
        "abcdefgh23456789 (1).dwsync",
        "abcdefgh23456789.sync-conflict-20260101-120000-ABCDEFG.dwsync",
        ".abcdefgh23456789.dwsync.new",
        "../defgh23456789.dwsync",
        "README.txt",
    ] {
        assert_eq!(owner(name), None, "{name}");
    }
}

#[test]
fn a_version_knows_what_came_before() {
    let seen = |counts: &[(&str, u64)]| -> Seen {
        let counts = counts.iter().map(|(id, count)| (id.to_string(), *count));
        counts.collect()
    };
    let (a, ab, b) = (
        seen(&[("a", 1)]),
        seen(&[("a", 1), ("b", 1)]),
        seen(&[("b", 2)]),
    );
    assert_eq!(order(&a, &ab), Some(Ordering::Less));
    assert_eq!(order(&ab, &a), Some(Ordering::Greater));
    assert_eq!(order(&a, &a), Some(Ordering::Equal));
    assert_eq!(order(&ab, &b), None);
}

fn block(config: Value) -> Value {
    json!({ "config": config })
}

#[test]
fn both_changes_of_a_block_are_kept() {
    let base = block(json!({"name": "A", "websites": ["a", "b"], "color": "blue"}));
    let one = block(json!({"name": "B", "websites": ["a", "b", "c"], "color": "blue"}));
    let two = block(json!({"name": "A", "websites": ["b", "d"], "color": "red"}));
    let merged = merge(Kind::Block, Some(&base), Some(&one), Some(&two), NOW);
    let both = block(json!({"name": "B", "websites": ["b", "d", "c"], "color": "red"}));
    assert_eq!(merged, Some(both));
    // The later one counts where both changed the same.
    let three = block(json!({"name": "C", "websites": ["a", "b"], "color": "blue"}));
    let merged = merge(Kind::Block, Some(&base), Some(&one), Some(&three), NOW).unwrap();
    assert_eq!(merged["config"]["name"], "C");
    assert_eq!(merged["config"]["websites"], json!(["a", "b", "c"]));
    assert_eq!(merge(Kind::Block, Some(&base), Some(&one), None, NOW), None);
}

/// One computer sets the lock, the other one a password.
#[test]
fn a_merged_password_lock_has_a_password() {
    let lock = |lock: &str| block(json!({"name": "A", "lock": lock}));
    let mut with_password = lock("password");
    with_password["password_hash"] = "hash".into();
    let base = Some(&with_password);
    let mut other = with_password.clone();
    other["config"]["color"] = "red".into();
    other["password_hash"] = "new".into();
    let merged = merge(Kind::Block, base, Some(&lock("none")), Some(&other), NOW).unwrap();
    assert_eq!(merged["password_hash"], "new");
    let merged = merge(
        Kind::Block,
        Some(&lock("none")),
        Some(&with_password),
        Some(&other),
        NOW,
    );
    assert_eq!(merged.unwrap()["password_hash"], "new");
}

#[test]
fn the_longer_session_wins() {
    let session = |until: f64| json!({"start": NOW, "until": until});
    let (short, long) = (session(NOW + 600.0), session(NOW + 900.0));
    for (a, b) in [(&short, &long), (&long, &short)] {
        let longer = Some(long.clone());
        assert_eq!(merge(Kind::Session, None, Some(a), Some(b), NOW), longer);
        assert_eq!(join(Kind::Session, Some(a), Some(b), NOW), longer);
    }
    // One that is over is the same as none, and clocks differ a bit.
    assert!(same(Kind::Session, Some(&session(NOW - 5.0)), None, NOW));
    assert!(same(
        Kind::Session,
        Some(&short),
        Some(&session(NOW + 610.0)),
        NOW
    ));
    assert!(!same(Kind::Session, Some(&short), None, NOW));
}

/// What only a newer version of DeepWork knows goes on to the others.
#[test]
fn fields_of_newer_versions_survive() {
    let base = block(json!({"name": "A"}));
    let newer = json!({"config": {"name": "A", "mood": "good"}, "pet": 1});
    let mine = block(json!({"name": "B"}));
    let merged = merge(Kind::Block, Some(&base), Some(&newer), Some(&mine), NOW).unwrap();
    assert_eq!(
        merged,
        json!({"config": {"name": "B", "mood": "good"}, "pet": 1})
    );
    assert_eq!(Kind::of("mood/today"), None);
}

#[test]
fn the_folder_is_found_again() {
    let dir = temp_dir();
    let inner = dir.join("DeepWork Sync");
    assert_eq!(shared_folder(&dir), inner);
    assert_eq!(shared_folder(&inner), inner);
    Folder::new(&inner).create().unwrap();
    assert!(inner.join("README.txt").exists());
    let file = "abcdefgh23456789.dwsync";
    fs::write(dir.join(file), "").unwrap();
    assert_eq!(shared_folder(&dir), &*dir);
    fs::write(inner.join(file), "").unwrap();
    assert_eq!(shared_folder(&dir), inner);
}

#[test]
fn a_folder_shows_only_whole_files() {
    let dir = temp_dir();
    let folder = Folder::new(&*dir);
    let name = "abcdefgh23456789.dwsync";
    assert_eq!(folder.list(), Ok(vec![]));
    folder.write(name, b"one").unwrap();
    let before = folder.list().unwrap();
    assert_eq!(folder.read(name).unwrap(), b"one");
    folder.write(name, b"other").unwrap();
    let after = folder.list().unwrap();
    assert_eq!(after.len(), 1);
    assert_ne!(before, after);
    folder.remove(name).unwrap();
    folder.remove(name).unwrap();
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
fn the_memory_is_private_and_comes_back() {
    let dir = temp_dir();
    let path = dir.join("deeper/sync.json");
    assert!(Memory::load(&path).unwrap().is_none());
    let place = PlaceConfig::Folder {
        path: dir.to_path_buf(),
    };
    let memory = Memory::new(place.clone(), None);
    assert!(!memory.is_joining);
    memory.save(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let again = Memory::load(&path).unwrap().unwrap();
    assert_eq!(again.code(), memory.code());
    assert_eq!((again.place, again.computer), (place, memory.computer));
    fs::write(&path, "{}").unwrap();
    assert!(Memory::load(&path).unwrap_err().contains("sync.json"));
}
