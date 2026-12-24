use super::*;

#[test]
fn started_programs_do_not_get_the_settings() {
    let mut command = Command::new("cmd");
    command.env("OTHER", "1");
    remove_settings(&mut command);
    let removed: Vec<_> = command
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_owned())
        .collect();
    assert_eq!(removed.len(), SETTINGS.len() + LAYER_SETTINGS.len());
    assert!(SETTINGS.iter().all(|(n, _)| removed.iter().any(|r| r == n)));
}

#[test]
fn the_layer_is_only_asked_for_if_it_is_installed() {
    let app = std::env::temp_dir().join(format!("deepwork-layer-{}", std::process::id()));
    let folder = app.join("vulkan");
    std::fs::create_dir_all(&folder).unwrap();
    assert_eq!(layer_settings(&app), None);
    std::fs::write(folder.join("deepwork-layer.json"), "{}").unwrap();
    let found = layer_settings(&app);
    std::fs::remove_dir_all(&app).unwrap();
    assert_eq!(found, Some([LAYER.into(), folder.into()]));
}

#[test]
fn the_app_and_the_layer_agree_on_its_name() {
    let manifest = include_str!("../../../../../vulkan-layer/deepwork-layer.json");
    let manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
    assert_eq!(manifest["layer"]["name"], LAYER);
}
