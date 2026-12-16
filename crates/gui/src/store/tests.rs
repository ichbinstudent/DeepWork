use std::cell::Cell;
use std::rc::Rc;

use deepwork_core::model::BlockConfig;
use deepwork_core::protocol::{BlockStatus, Capabilities, HardcoreStatus, NetStatus, Status};

use super::*;

fn make_status(
    config_version: u64,
    configs_omitted: bool,
    active: bool,
    websites: Vec<String>,
) -> Status {
    let count = websites.len();
    Status {
        version: deepwork_core::VERSION.into(),
        now: 1_800_000_000.0,
        frozen_until: 0.0,
        blocks: vec![BlockStatus {
            id: "blk-1".into(),
            config: if configs_omitted {
                BlockConfig::default()
            } else {
                BlockConfig {
                    name: "Focus".into(),
                    websites,
                    ..Default::default()
                }
            },
            active,
            enforcing: active,
            effective_website_count: if configs_omitted { 10_000 } else { count },
            ..Default::default()
        }],
        settings: Default::default(),
        net: NetStatus::default(),
        hardcore: HardcoreStatus::default(),
        capabilities: Capabilities::all("Linux"),
        config_version,
        configs_omitted,
    }
}

#[test]
fn merges_slim_status_preserving_cached_configs() {
    let store = Store::with_client(Client::new("/nonexistent/deepwork-test.sock"));
    let sites: Vec<String> = (0..10_000)
        .map(|i| format!("site-{i}.example.com"))
        .collect();

    // Initial full status caches the BlockConfig under config_version = 2.
    store.set_status(Ok(make_status(2, false, false, sites.clone())));
    assert_eq!(store.known_config_version.load(Ordering::SeqCst), 2);
    let s1 = store.status().unwrap();
    assert!(!s1.blocks[0].active);
    assert_eq!(s1.blocks[0].config.websites.len(), 10_000);
    drop(s1);

    // Subsequent slim status updates runtime fields while preserving cached BlockConfig.
    store.set_status(Ok(make_status(2, true, true, vec![])));
    let s2 = store.status().unwrap();
    assert!(!s2.configs_omitted);
    assert!(s2.blocks[0].active);
    assert!(s2.blocks[0].enforcing);
    assert_eq!(s2.blocks[0].config.name, "Focus");
    assert_eq!(s2.blocks[0].config.websites.len(), 10_000);
    assert_eq!(s2.blocks[0].config.websites[0], "site-0.example.com");
}

#[cfg(unix)]
#[test]
fn refetches_full_status_on_unknown_config_version() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let path =
        std::env::temp_dir().join(format!("deepwork-store-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();

    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        // Verify the client requested a full status (no known_config_version).
        assert_eq!(line.trim(), r#"{"cmd":"status"}"#);
        let full = make_status(9, false, true, vec!["reddit.com".into()]);
        let mut out =
            serde_json::to_vec(&deepwork_core::protocol::Response::typed_ok(full)).unwrap();
        out.push(b'\n');
        let mut writer = stream;
        writer.write_all(&out).unwrap();
    });

    let store = Store::with_client(Client::new(path.to_string_lossy().into_owned()));
    // Receive a slim status for an unknown version (e.g. after daemon restart).
    store.set_status(Ok(make_status(9, true, true, vec![])));
    server.join().unwrap();
    let _ = std::fs::remove_file(&path);

    let s = store.status().unwrap();
    assert_eq!(s.config_version, 9);
    assert!(!s.configs_omitted);
    assert_eq!(s.blocks[0].config.websites, vec!["reddit.com"]);
}

#[test]
fn visibility_gates_ui_subscribers_but_not_tray() {
    let store = Store::with_client(Client::new("/nonexistent/deepwork-test.sock"));
    let tray_calls = Rc::new(Cell::new(0usize));
    let ui_calls = Rc::new(Cell::new(0usize));
    {
        let c = tray_calls.clone();
        store.subscribe(move || c.set(c.get() + 1));
    }
    {
        let c = ui_calls.clone();
        store.subscribe_ui(move || c.set(c.get() + 1));
    }

    // Window hidden to tray: only tray subscriber runs.
    store.set_ui_visible(false);
    store.set_status(Ok(make_status(1, false, false, vec!["a.com".into()])));
    store.set_status(Ok(make_status(1, true, true, vec![])));
    assert_eq!(tray_calls.get(), 2);
    assert_eq!(ui_calls.get(), 0);

    // Becoming visible immediately refreshes UI subscribers.
    store.set_ui_visible(true);
    assert_eq!(tray_calls.get(), 2);
    assert_eq!(ui_calls.get(), 1);

    // While visible, both tray and UI subscribers run.
    store.set_status(Ok(make_status(1, true, true, vec![])));
    assert_eq!(tray_calls.get(), 3);
    assert_eq!(ui_calls.get(), 2);
}
