use std::path::{Path, PathBuf};

use super::*;

fn temp_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-native-host-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn validate_chromium_extension_id_enforces_strict_format() {
    assert_eq!(
        validate_chromium_extension_id(DEFAULT_CHROMIUM_EXTENSION_ID),
        Ok(DEFAULT_CHROMIUM_EXTENSION_ID.to_string())
    );
    assert_eq!(
        validate_chromium_extension_id("  abcdefghijklmnopabcdefghijklmnop  "),
        Ok("abcdefghijklmnopabcdefghijklmnop".to_string())
    );

    // Empty / whitespace.
    assert!(validate_chromium_extension_id("").is_err());
    assert!(validate_chromium_extension_id("   ").is_err());

    // Wrong length.
    assert!(validate_chromium_extension_id("abcdefghijklmnop").is_err());
    assert!(validate_chromium_extension_id("abcdefghijklmnopabcdefghijklmnopa").is_err());

    // Uppercase or out-of-range characters (`q`..`z`, digits, punctuation).
    assert!(validate_chromium_extension_id("ABCDEFGHIJKLMNOPabcdefghijklmnop").is_err());
    assert!(validate_chromium_extension_id("qbcdefghijklmnopabcdefghijklmnop").is_err());
    assert!(validate_chromium_extension_id("1bcdefghijklmnopabcdefghijklmnop").is_err());
    assert!(validate_chromium_extension_id("chrome-extension://abcdefghijklmnop/").is_err());
}

#[test]
fn manifest_json_generators_produce_valid_native_messaging_manifests() {
    let launcher = Path::new("/usr/local/lib/deepwork/deepwork-native-host.sh");

    let chromium = chromium_manifest_json(launcher, DEFAULT_CHROMIUM_EXTENSION_ID).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&chromium).unwrap();
    assert_eq!(parsed["name"], NATIVE_HOST_NAME);
    assert_eq!(parsed["type"], "stdio");
    assert_eq!(
        parsed["path"],
        "/usr/local/lib/deepwork/deepwork-native-host.sh"
    );
    assert_eq!(
        parsed["allowed_origins"],
        serde_json::json!([format!(
            "chrome-extension://{DEFAULT_CHROMIUM_EXTENSION_ID}/"
        )])
    );

    // Invalid ID is rejected before producing JSON.
    assert!(chromium_manifest_json(launcher, "REPLACE_WITH_EXTENSION_ID").is_err());

    let firefox = firefox_manifest_json(launcher);
    let parsed_ff: serde_json::Value = serde_json::from_str(&firefox).unwrap();
    assert_eq!(parsed_ff["name"], NATIVE_HOST_NAME);
    assert_eq!(parsed_ff["type"], "stdio");
    assert_eq!(
        parsed_ff["path"],
        "/usr/local/lib/deepwork/deepwork-native-host.sh"
    );
    assert_eq!(
        parsed_ff["allowed_extensions"],
        serde_json::json!([FIREFOX_EXTENSION_ID])
    );
}

#[test]
fn linux_per_user_registration_writes_detected_browsers_and_firefox() {
    let root = temp_root("linux");
    let home = root.join("home");
    let xdg = root.join("xdg");
    let launcher = root.join("deepwork-native-host.sh");
    std::fs::write(&launcher, "#!/bin/sh\n").unwrap();

    // Simulate Chrome and Brave config directories present.
    std::fs::create_dir_all(xdg.join("google-chrome")).unwrap();
    std::fs::create_dir_all(xdg.join("BraveSoftware").join("Brave-Browser")).unwrap();

    let report = register_linux_in_root(
        &home,
        Some(&xdg),
        &launcher,
        Some("abcdefghijklmnopabcdefghijklmnop"),
        true,
        false,
    )
    .unwrap();

    assert_eq!(
        report.registered,
        vec![
            NativeHostBrowser::Chrome,
            NativeHostBrowser::Brave,
            NativeHostBrowser::Firefox,
        ]
    );

    // Verify Chrome manifest contents.
    let chrome_manifest = linux_manifest_path(&home, Some(&xdg), NativeHostBrowser::Chrome);
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&chrome_manifest).unwrap()).unwrap();
    assert_eq!(
        parsed["allowed_origins"],
        serde_json::json!(["chrome-extension://abcdefghijklmnopabcdefghijklmnop/"])
    );
    assert_eq!(parsed["path"], launcher.to_string_lossy().as_ref());

    // Verify Firefox manifest contents.
    let ff_manifest = linux_manifest_path(&home, Some(&xdg), NativeHostBrowser::Firefox);
    let parsed_ff: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ff_manifest).unwrap()).unwrap();
    assert_eq!(
        parsed_ff["allowed_extensions"],
        serde_json::json!([FIREFOX_EXTENSION_ID])
    );

    // Detection picks up the registered browsers.
    let detected = detect_linux_registrations_in_root(&home, Some(&xdg));
    assert_eq!(
        detected,
        vec![
            NativeHostBrowser::Chrome,
            NativeHostBrowser::Brave,
            NativeHostBrowser::Firefox,
        ]
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn linux_registration_falls_back_to_all_chromium_browsers_when_none_detected() {
    let root = temp_root("linux-fallback");
    let home = root.join("home");
    let launcher = root.join("deepwork-native-host.sh");
    std::fs::write(&launcher, "#!/bin/sh\n").unwrap();

    let report = register_linux_in_root(
        &home,
        None,
        &launcher,
        Some(DEFAULT_CHROMIUM_EXTENSION_ID),
        false,
        false,
    )
    .unwrap();

    assert_eq!(
        report.registered,
        NativeHostBrowser::CHROMIUM_BROWSERS.to_vec()
    );
    assert_eq!(
        detect_linux_registrations_in_root(&home, None),
        NativeHostBrowser::CHROMIUM_BROWSERS.to_vec()
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn macos_per_user_registration_writes_and_detects_manifests() {
    let root = temp_root("macos");
    let home = root.join("home");
    let launcher = root.join("deepwork-native-host.sh");
    std::fs::write(&launcher, "#!/bin/sh\n").unwrap();

    std::fs::create_dir_all(
        home.join("Library")
            .join("Application Support")
            .join("Microsoft Edge"),
    )
    .unwrap();

    let report =
        register_macos_in_root(&home, &launcher, Some(DEFAULT_CHROMIUM_EXTENSION_ID), true)
            .unwrap();

    assert_eq!(
        report.registered,
        vec![NativeHostBrowser::Edge, NativeHostBrowser::Firefox]
    );
    assert_eq!(
        detect_macos_registrations_in_root(&home),
        vec![NativeHostBrowser::Edge, NativeHostBrowser::Firefox]
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn windows_registry_subkeys_target_per_browser_native_messaging_hosts() {
    assert!(
        NativeHostBrowser::Chrome
            .windows_registry_subkey()
            .contains(r"Google\Chrome\NativeMessagingHosts")
    );
    assert!(
        NativeHostBrowser::Edge
            .windows_registry_subkey()
            .contains(r"Microsoft\Edge\NativeMessagingHosts")
    );
    assert!(
        NativeHostBrowser::Firefox
            .windows_registry_subkey()
            .contains(r"Mozilla\NativeMessagingHosts")
    );
}
