use deepwork_core::testing::{TempDir, temp_dir};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::GroupPolicy::{RegisterGPNotification, UnregisterGPNotification};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::*;
use crate::browser::tests::{Sites, many, sites};

/// Policies of two browsers below an own key of the current user.
struct Test {
    root: String,
    dir: TempDir,
    store: RegistryPolicies,
}

fn delete(path: &str) {
    // SAFETY: valid path.
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, wide(path).as_ptr());
        RegDeleteKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), KEY_WOW64_64KEY, 0);
    }
}

impl Test {
    fn new(name: &str) -> Self {
        let root = format!(r"Software\DeepWorkTest{name}{}", std::process::id());
        delete(&root);
        let dir = temp_dir();
        let store = Self::store(&root, &dir);
        Self { root, dir, store }
    }

    fn store(root: &str, dir: &TempDir) -> RegistryPolicies {
        let keys = [r"Google\Chrome", "Chromium"].map(|key| format!(r"{root}\{key}"));
        RegistryPolicies::new(Hive::User, keys.into(), dir.join("before.json"))
    }

    /// The service starts again.
    fn restart(&mut self) {
        self.store = Self::store(&self.root, &self.dir);
    }

    /// Returns whether anything was changed.
    fn write(&self, rules: &str) -> bool {
        self.store.write(sites(rules).rules()).unwrap()
    }

    fn chrome(&self) -> Key {
        let key = Key::open(HKEY_CURRENT_USER, &self.store.keys[0], true);
        key.unwrap_or_else(|| Key::create(HKEY_CURRENT_USER, &self.store.keys[0]).unwrap())
    }

    /// The policies of Chrome, `-` for the ones that aren't there.
    fn policies(&self) -> String {
        let key = self.chrome();
        let values = NAMES.map(|name| match key.get(name) {
            Some(Saved::Sz(text)) => text,
            Some(Saved::Dword(number)) => number.to_string(),
            _ => key
                .read_list(name)
                .map_or("-".into(), |list| list.join(" ")),
        });
        values.join(", ")
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        delete(&self.root);
    }
}

fn list(sites: &str) -> Saved {
    Saved::List(sites.split(' ').map(str::to_string).collect())
}

/// After which changed keys are told from unchanged ones by their time.
fn settle() {
    std::thread::sleep(Duration::from_millis(75));
}

#[test]
fn policies_are_put_back_after_a_block() {
    // A browser that already has policies of its own.
    let mut test = Test::new("Own");
    test.chrome()
        .set_sz("DnsOverHttpsMode", "automatic")
        .unwrap();
    test.chrome()
        .set("URLBlocklist", &list("example.net"))
        .unwrap();
    test.chrome()
        .set("URLAllowlist", &list("corp.internal"))
        .unwrap();
    let before = "automatic, -, example.net, corp.internal";
    for _ in 0..2 {
        assert!(test.write("reddit.com"));
        assert_eq!(
            test.policies(),
            "off, 0, example.net reddit.com, corp.internal"
        );
        // A second block keeps the original entries, not the first block's.
        assert!(test.write("example.net youtube.com !youtube.com/@mitocw"));
        let policies = "off, 0, example.net youtube.com, corp.internal youtube.com/@mitocw";
        assert_eq!(test.policies(), policies);
        test.restart();
        assert!(test.write("youtube.com"));
        assert_eq!(
            test.policies(),
            "off, 0, example.net youtube.com, corp.internal"
        );
        assert!(test.write(""));
        assert_eq!(test.policies(), before);
        assert!(!test.store.backup.exists());
        assert!(!test.write(""), "nothing to put back");
    }
}

#[test]
fn keys_are_removed_unless_somebody_else_uses_them() {
    let mut test = Test::new("New");
    let there = |test: &Test| Key::open(HKEY_CURRENT_USER, &test.root, false).is_some();
    assert!(!test.write(""));
    let local = "localhost 127.0.0.1 [::1]";
    assert!(test.write("reddit.com +docs.rs"));
    let policies = format!("off, 0, http://* https://* reddit.com, docs.rs {local}");
    assert_eq!(test.policies(), policies);
    // No other allowlist mode is left over from before a restart.
    test.restart();
    assert!(test.write("reddit.com"));
    assert_eq!(test.policies(), "off, 0, reddit.com, -");
    assert!(!test.write("reddit.com"));
    assert!(there(&test) && test.write("") && !there(&test));

    assert!(test.write("reddit.com"));
    test.chrome()
        .set_sz("HomepageLocation", "https://example.org")
        .unwrap();
    assert!(test.write(""));
    let home = Saved::Sz("https://example.org".into());
    assert_eq!(test.chrome().get("HomepageLocation"), Some(home));
    assert_eq!(test.policies(), "-, -, -, -");
}

#[test]
fn changes_by_others_are_undone() {
    let test = Test::new("Heal");
    let long = |letter| many(letter, CHROMIUM_MAX_ENTRIES);
    let long = Sites {
        blocked: long('b'),
        allowed: Some(long('a')),
        exceptions: vec![],
    };
    let changes: [fn(&Key); 6] = [
        |key| key.set_sz("DnsOverHttpsMode", "automatic").unwrap(),
        |key| key.delete_value("BuiltInDnsClientEnabled"),
        |key| key.delete_tree("URLBlocklist"),
        |key| key.set("URLAllowlist", &list("*")).unwrap(),
        // Just one entry, as long as before.
        |key| {
            Key::open(key.handle(), "URLBlocklist", true)
                .unwrap()
                .set_sz("1", "x0000.example")
                .unwrap()
        },
        |key| delete_key(key),
    ];
    for rules in [
        sites("bad.example.com +example.com"),
        long,
        sites("reddit.com"),
    ] {
        let write = || test.store.write(rules.rules()).unwrap();
        assert!(write());
        let expected = test.policies();
        // Right after writing, and when keys are told by their time.
        for settled in [false, true] {
            for change in &changes {
                if settled {
                    settle();
                    assert!(!write());
                    assert_eq!(test.store.cache.lock().unwrap().in_order.len(), 2);
                    assert!(!write());
                }
                change(&test.chrome());
                assert_ne!(test.policies(), expected);
                assert!(write());
                assert_eq!(test.policies(), expected);
            }
        }
    }
    assert!(test.write(""));
}

fn delete_key(key: &Key) {
    for name in &NAMES[..2] {
        key.delete_value(name);
    }
    for name in &NAMES[2..] {
        key.delete_tree(name);
    }
}

#[test]
fn lists_get_the_first_entries() {
    let test = Test::new("Long");
    test.chrome()
        .set("URLBlocklist", &list("first.example b0001.example"))
        .unwrap();
    let blocked = many('b', 5000);
    let rules = Rules {
        blocked: &blocked,
        ..Rules::default()
    };
    assert!(test.store.write(rules).unwrap());
    let list = test.chrome().read_list("URLBlocklist").unwrap();
    assert_eq!(list.len(), CHROMIUM_MAX_ENTRIES);
    let first = [
        "first.example",
        "b0001.example",
        "b0000.example",
        "b0002.example",
    ];
    assert_eq!(list[..4], first);
}

#[test]
fn only_installed_browsers_are_listed() {
    let dir = temp_dir();
    let for_everyone = dir.join("Program Files (x86)");
    let for_one_person = dir.join(r"Users\kim\AppData\Local");
    let put = |folder: &std::path::Path, program: &str| {
        let file = folder.join(program);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    };
    let folders = [for_everyone.clone(), for_one_person.clone()];
    let keys: Vec<String> = BROWSERS.iter().map(|b| b.key.to_string()).collect();
    assert!(installed_browsers(&keys, &folders).is_empty());

    put(&for_everyone, r"Microsoft\Edge\Application\msedge.exe");
    put(&for_one_person, r"Google\Chrome SxS\Application\chrome.exe");
    // A folder that an uninstalled browser left behind.
    fs::create_dir_all(for_everyone.join(r"BraveSoftware\Brave-Browser\Application")).unwrap();
    assert_eq!(installed_browsers(&keys, &folders), ["Chrome", "Edge"]);
    assert_eq!(installed_browsers(&keys[1..], &folders), ["Edge"]);
}

#[test]
fn policy_changes_reach_programs_that_wait_for_them() {
    // Browsers wait for policy changes the same way.
    // SAFETY: valid arguments; the event is closed after its last use.
    unsafe {
        let event = CreateEventW(null(), 0, 0, null());
        assert!(!event.is_null());
        assert_ne!(RegisterGPNotification(event, 1), 0);
        if publish_policy_change() {
            assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
        } else {
            eprintln!("skipped: needs administrator rights");
        }
        UnregisterGPNotification(event);
        CloseHandle(event);
    }
}
