use deepwork_core::model::WebsiteMode;
use deepwork_core::protocol::Capabilities;

use super::{allow_only_subtitle, website_group_description};

#[test]
fn windows_allowlist_copy_warns_about_unmanaged_browsers_and_firefox_restart() {
    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: true,
        firefox_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("Chrome, Edge, Brave, Chromium, and Firefox"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("Windows"));
    assert!(sub.contains("unmanaged browsers"));
    assert!(sub.contains("Firefox"));
}

#[test]
fn macos_allowlist_copy_states_firefox_only_and_warns_about_chromium_safari_and_restart() {
    let caps = Capabilities {
        os: "macOS".into(),
        websites: true,
        website_allowlist: true,
        website_allowlist_network: false,
        browser_policies: true,
        chromium_policies: false,
        firefox_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("Firefox only"));
    assert!(desc.contains("Chrome, Edge, Brave, Safari"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("Firefox only on macOS"));
    assert!(sub.contains("Chrome, Safari"));
    assert!(sub.contains("restart"));
}

#[test]
fn linux_full_allowlist_copy_reports_full_network_coverage() {
    let caps = Capabilities::all("Linux");
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(!desc.contains("unmanaged browsers"));
    assert!(!desc.contains("Restart already-open Firefox"));
    assert_eq!(sub, "Only the websites on the list may be reached");
}

#[test]
fn legacy_daemon_allowlist_copy_falls_back_gracefully() {
    let caps = Capabilities {
        os: "Windows".into(),
        websites: true,
        website_allowlist: true,
        browser_policies: true,
        https_filter: false,
        ..Default::default()
    };
    let desc = website_group_description(WebsiteMode::Allow, &caps);
    let sub = allow_only_subtitle(&caps);

    assert!(desc.contains("supported browsers"));
    assert!(desc.contains("unmanaged browsers"));
    assert!(desc.contains("Restart already-open Firefox windows"));
    assert!(sub.contains("unmanaged browsers"));
    assert!(sub.contains("restart"));
}
