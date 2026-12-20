use super::*;

#[test]
fn list_app_names_filters_by_os_and_prefers_installed_names() {
    let social = lists::get("social").expect("social list");
    let linux_names = list_app_names_for(social, lists::TargetOs::Linux, &[]);
    assert_eq!(linux_names, vec!["Tokodon", "Tuba"]);

    let mac_names = list_app_names_for(social, lists::TargetOs::MacOs, &[]);
    assert!(mac_names.is_empty());

    let win_names = list_app_names_for(social, lists::TargetOs::Windows, &[]);
    assert_eq!(
        win_names,
        vec!["Facebook", "Instagram", "LinkedIn", "TikTok", "X (Twitter)"]
    );
    assert!(
        win_names.iter().all(|n| !n.contains('_')),
        "Windows preview should show friendly labels, not AppX IDs: {win_names:?}"
    );

    let installed = vec![AppEntry {
        name: "Tokodon (Custom)".into(),
        icon: apps::LazyIcon::none(),
        rules: vec!["org.kde.tokodon".into(), "tokodon".into()],
        allow_path: None,
        detail: "org.kde.tokodon".into(),
    }];
    let resolved = list_app_names_for(social, lists::TargetOs::Linux, &installed);
    assert_eq!(resolved, vec!["Tokodon (Custom)", "Tuba"]);
}
