//! Persistent GUI preferences stored in `settings.json`.

use std::path::{Path, PathBuf};

use gtk::glib;
use serde::{Deserialize, Serialize};

pub const DEFAULT_DURATION_MINUTES: u32 = 60;
pub const MIN_DURATION_MINUTES: u32 = 1;
pub const MAX_DURATION_MINUTES: u32 = 24 * 30 * 60 + 59;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiPrefs {
    pub show_timer: bool,
    pub last_block_id: Option<String>,
    pub last_duration_minutes: Option<u32>,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            show_timer: true,
            last_block_id: None,
            last_duration_minutes: None,
        }
    }
}

impl GuiPrefs {
    pub fn last_start(&self) -> (Option<String>, u32) {
        (
            self.last_block_id.clone(),
            clamp_duration(self.last_duration_minutes),
        )
    }
}

pub fn clamp_duration(minutes: Option<u32>) -> u32 {
    minutes
        .map(|m| m.clamp(MIN_DURATION_MINUTES, MAX_DURATION_MINUTES))
        .unwrap_or(DEFAULT_DURATION_MINUTES)
}

pub fn settings_path() -> PathBuf {
    glib::user_config_dir()
        .join("deepwork")
        .join("settings.json")
}

fn load_from(path: &Path) -> GuiPrefs {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<GuiPrefs>(&s).ok())
        .unwrap_or_default()
}

fn save_to(path: &Path, prefs: &GuiPrefs) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string(prefs) {
        let _ = std::fs::write(path, json);
    }
}

fn update_at(path: &Path, f: impl FnOnce(&mut GuiPrefs)) {
    let mut prefs = load_from(path);
    f(&mut prefs);
    save_to(path, &prefs);
}

pub fn load() -> GuiPrefs {
    load_from(&settings_path())
}

pub fn update(f: impl FnOnce(&mut GuiPrefs)) {
    update_at(&settings_path(), f);
}

#[cfg_attr(windows, allow(dead_code))]
pub fn load_show_timer() -> bool {
    load().show_timer
}

#[cfg_attr(windows, allow(dead_code))]
pub fn save_show_timer(on: bool) {
    update(|p| p.show_timer = on);
}

pub fn last_duration_minutes() -> u32 {
    clamp_duration(load().last_duration_minutes)
}

pub fn last_start() -> (Option<String>, u32) {
    load().last_start()
}

pub fn save_last_start(block_id: &str, duration_minutes: u32) {
    let clamped = duration_minutes.clamp(MIN_DURATION_MINUTES, MAX_DURATION_MINUTES);
    update(|p| {
        p.last_block_id = Some(block_id.to_string());
        p.last_duration_minutes = Some(clamped);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_settings_path() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("deepwork-prefs-test-{}-{id}", std::process::id()))
            .join("settings.json")
    }

    fn cleanup(path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn missing_file_returns_defaults() {
        let path = temp_settings_path();
        let prefs = load_from(&path);
        assert_eq!(prefs, GuiPrefs::default());
        assert!(prefs.show_timer);
        assert_eq!(prefs.last_block_id, None);
        assert_eq!(prefs.last_duration_minutes, None);
    }

    #[test]
    fn malformed_json_falls_back_to_defaults() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not valid json").unwrap();

        let prefs = load_from(&path);
        assert_eq!(prefs, GuiPrefs::default());

        cleanup(&path);
    }

    #[test]
    fn update_preserves_show_timer_and_quick_start_fields() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false}"#).unwrap();

        update_at(&path, |p| {
            p.last_block_id = Some("focus-1".into());
            p.last_duration_minutes = Some(25);
        });
        let after_start = load_from(&path);
        assert!(!after_start.show_timer);
        assert_eq!(after_start.last_block_id.as_deref(), Some("focus-1"));
        assert_eq!(after_start.last_duration_minutes, Some(25));

        update_at(&path, |p| {
            p.show_timer = true;
        });
        let after_toggle = load_from(&path);
        assert!(after_toggle.show_timer);
        assert_eq!(after_toggle.last_block_id.as_deref(), Some("focus-1"));
        assert_eq!(after_toggle.last_duration_minutes, Some(25));

        cleanup(&path);
    }

    #[test]
    fn clamp_duration_handles_missing_and_out_of_range_values() {
        assert_eq!(clamp_duration(None), DEFAULT_DURATION_MINUTES);
        assert_eq!(clamp_duration(Some(0)), MIN_DURATION_MINUTES);
        assert_eq!(clamp_duration(Some(1)), 1);
        assert_eq!(clamp_duration(Some(45)), 45);
        assert_eq!(
            clamp_duration(Some(MAX_DURATION_MINUTES)),
            MAX_DURATION_MINUTES
        );
        assert_eq!(
            clamp_duration(Some(MAX_DURATION_MINUTES + 1000)),
            MAX_DURATION_MINUTES
        );
    }

    #[test]
    fn last_start_returns_block_id_and_clamped_duration() {
        let default_prefs = GuiPrefs::default();
        assert_eq!(default_prefs.last_start(), (None, DEFAULT_DURATION_MINUTES));

        let prefs = GuiPrefs {
            show_timer: true,
            last_block_id: Some("deep-work".into()),
            last_duration_minutes: Some(45),
        };
        assert_eq!(prefs.last_start(), (Some("deep-work".into()), 45));

        let out_of_range = GuiPrefs {
            show_timer: true,
            last_block_id: Some("deep-work".into()),
            last_duration_minutes: Some(0),
        };
        assert_eq!(
            out_of_range.last_start(),
            (Some("deep-work".into()), MIN_DURATION_MINUTES)
        );
    }
}
