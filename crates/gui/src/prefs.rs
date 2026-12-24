//! Persistent GUI preferences stored in `settings.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gtk::glib;
use serde::{Deserialize, Serialize};

use crate::platform::dnd_model::DndBackendKind;

pub const DEFAULT_DURATION_MINUTES: u32 = 60;
pub const MIN_DURATION_MINUTES: u32 = 1;
pub const MAX_DURATION_MINUTES: u32 = 24 * 30 * 60 + 59;

pub const DEFAULT_HOOK_TIMEOUT_SECS: u32 = 30;
pub const MIN_HOOK_TIMEOUT_SECS: u32 = 1;
pub const MAX_HOOK_TIMEOUT_SECS: u32 = 300;

pub const DEFAULT_GLOBAL_SHORTCUT_ACCEL: &str = "<Control><Alt>d";

pub const DEFAULT_CHIME_VOLUME: u8 = 75;
pub const DEFAULT_AMBIENT_VOLUME: u8 = 40;
pub const MAX_AUDIO_VOLUME: u8 = 100;

/// Selectable timbre for built-in session/break transition chimes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChimeTone {
    #[default]
    Gentle,
    Crisp,
    Marimba,
}

impl ChimeTone {
    pub const ALL: [Self; 3] = [Self::Gentle, Self::Crisp, Self::Marimba];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gentle => "Gentle",
            Self::Crisp => "Crisp",
            Self::Marimba => "Marimba",
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::Gentle => 0,
            Self::Crisp => 1,
            Self::Marimba => 2,
        }
    }

    pub fn from_index(index: u32) -> Self {
        Self::ALL.get(index as usize).copied().unwrap_or_default()
    }
}

/// Built-in procedural ambient soundscapes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbientSound {
    WhiteNoise,
    PinkNoise,
    #[default]
    BrownNoise,
    SoftRain,
}

impl AmbientSound {
    pub const ALL: [Self; 4] = [
        Self::WhiteNoise,
        Self::PinkNoise,
        Self::BrownNoise,
        Self::SoftRain,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::WhiteNoise => "White noise",
            Self::PinkNoise => "Pink noise",
            Self::BrownNoise => "Brown noise",
            Self::SoftRain => "Soft rain",
        }
    }

    pub fn index(self) -> u32 {
        match self {
            Self::WhiteNoise => 0,
            Self::PinkNoise => 1,
            Self::BrownNoise => 2,
            Self::SoftRain => 3,
        }
    }

    pub fn from_index(index: u32) -> Self {
        Self::ALL.get(index as usize).copied().unwrap_or_default()
    }
}

/// Persistent settings for transition chimes and procedural ambient soundscapes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioPrefs {
    pub chimes_enabled: bool,
    pub chime_tone: ChimeTone,
    /// Chime volume percentage (`0..=100`).
    pub chime_volume: u8,
    pub ambient_sound: AmbientSound,
    /// Ambient soundscape volume percentage (`0..=100`).
    pub ambient_volume: u8,
    pub ambient_auto_play: bool,
    pub muted: bool,
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            chimes_enabled: true,
            chime_tone: ChimeTone::default(),
            chime_volume: DEFAULT_CHIME_VOLUME,
            ambient_sound: AmbientSound::default(),
            ambient_volume: DEFAULT_AMBIENT_VOLUME,
            ambient_auto_play: false,
            muted: false,
        }
    }
}

impl AudioPrefs {
    pub fn normalized(&self) -> Self {
        Self {
            chimes_enabled: self.chimes_enabled,
            chime_tone: self.chime_tone,
            chime_volume: clamp_audio_volume(self.chime_volume),
            ambient_sound: self.ambient_sound,
            ambient_volume: clamp_audio_volume(self.ambient_volume),
            ambient_auto_play: self.ambient_auto_play,
            muted: self.muted,
        }
    }
}

pub fn clamp_audio_volume(volume: u8) -> u8 {
    volume.min(MAX_AUDIO_VOLUME)
}

fn default_global_shortcut_accel() -> String {
    DEFAULT_GLOBAL_SHORTCUT_ACCEL.to_string()
}

/// Persistent settings for the native OS global quick-start shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalShortcutPrefs {
    pub enabled: bool,
    /// Target block ID, or `None` to fall back to the last-used block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    /// Explicit session duration in minutes, or `None` to use the last-used/default duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_minutes: Option<u32>,
    /// GTK-format accelerator string (used directly on Windows and as a preferred trigger on Linux).
    #[serde(default = "default_global_shortcut_accel")]
    pub accelerator: String,
}

impl Default for GlobalShortcutPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            block_id: None,
            duration_minutes: None,
            accelerator: default_global_shortcut_accel(),
        }
    }
}

impl GlobalShortcutPrefs {
    pub fn effective_duration_minutes(&self, last_duration_minutes: Option<u32>) -> u32 {
        clamp_duration(self.duration_minutes.or(last_duration_minutes))
    }

    pub fn normalized(&self) -> Self {
        let block_id = self
            .block_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let duration_minutes = self
            .duration_minutes
            .map(|m| m.clamp(MIN_DURATION_MINUTES, MAX_DURATION_MINUTES));
        let accelerator = {
            let trimmed = self.accelerator.trim();
            if trimmed.is_empty() {
                default_global_shortcut_accel()
            } else {
                trimmed.to_string()
            }
        };
        Self {
            enabled: self.enabled,
            block_id,
            duration_minutes,
            accelerator,
        }
    }
}

/// User-configured shell commands for focus session and break transitions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookSet {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block_started: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block_ended: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub break_started: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub break_ended: String,
}

impl HookSet {
    pub fn normalized(&self) -> Self {
        Self {
            block_started: self.block_started.trim().to_string(),
            block_ended: self.block_ended.trim().to_string(),
            break_started: self.break_started.trim().to_string(),
            break_ended: self.break_ended.trim().to_string(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.block_started.trim().is_empty()
            && self.block_ended.trim().is_empty()
            && self.break_started.trim().is_empty()
            && self.break_ended.trim().is_empty()
    }

    pub fn command_for(&self, kind: &str) -> Option<&str> {
        let raw = match kind {
            "block_started" => &self.block_started,
            "block_ended" => &self.block_ended,
            "break_started" => &self.break_started,
            "break_ended" => &self.break_ended,
            _ => return None,
        };
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub fn set_for(&mut self, kind: &str, command: String) {
        match kind {
            "block_started" => self.block_started = command,
            "block_ended" => self.block_ended = command,
            "break_started" => self.break_started = command,
            "break_ended" => self.break_ended = command,
            _ => {}
        }
    }
}

/// Unprivileged per-user automation hook configuration stored in `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HooksPrefs {
    pub timeout_secs: u32,
    pub global: HookSet,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blocks: BTreeMap<String, HookSet>,
}

impl Default for HooksPrefs {
    fn default() -> Self {
        Self {
            timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
            global: HookSet::default(),
            blocks: BTreeMap::new(),
        }
    }
}

impl HooksPrefs {
    pub fn effective_timeout_secs(&self) -> u32 {
        clamp_hook_timeout(self.timeout_secs)
    }
}

pub fn clamp_hook_timeout(secs: u32) -> u32 {
    secs.clamp(MIN_HOOK_TIMEOUT_SECS, MAX_HOOK_TIMEOUT_SECS)
}

/// Persistent settings for automatic native OS Do Not Disturb during focus blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DndPrefs {
    /// Enable OS Do Not Disturb while a focus block is enforcing.
    pub enabled: bool,
    /// Temporarily restore OS notifications during scheduled or manual breaks.
    pub pause_during_breaks: bool,
}

/// Size of the main window, to open it again as it was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPrefs {
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiPrefs {
    pub show_timer: bool,
    pub last_block_id: Option<String>,
    pub last_duration_minutes: Option<u32>,
    #[serde(default)]
    pub hooks: HooksPrefs,
    #[serde(default)]
    pub global_shortcut: GlobalShortcutPrefs,
    #[serde(default)]
    pub dnd: DndPrefs,
    /// Set while DeepWork itself keeps notifications off, so that they come
    /// back even if the app was killed meanwhile.
    pub dnd_held: Option<DndBackendKind>,
    #[serde(default)]
    pub audio: AudioPrefs,
    pub setup_checklist_dismissed: bool,
    pub mini_timer_enabled: bool,
    pub mini_timer_auto_show: bool,
    pub window: Option<WindowPrefs>,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            show_timer: true,
            last_block_id: None,
            last_duration_minutes: None,
            hooks: HooksPrefs::default(),
            global_shortcut: GlobalShortcutPrefs::default(),
            dnd: DndPrefs::default(),
            dnd_held: None,
            audio: AudioPrefs::default(),
            setup_checklist_dismissed: false,
            mini_timer_enabled: false,
            mini_timer_auto_show: false,
            window: None,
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
        // Never leave half a file behind: it would reset every setting.
        let new = path.with_extension(format!("json.{}", std::process::id()));
        if std::fs::write(&new, json).is_err() || std::fs::rename(&new, path).is_err() {
            let _ = std::fs::remove_file(&new);
        }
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

pub fn load_setup_checklist_dismissed() -> bool {
    load().setup_checklist_dismissed
}

pub fn save_setup_checklist_dismissed(dismissed: bool) {
    update(|p| p.setup_checklist_dismissed = dismissed);
}

pub fn load_mini_timer_enabled() -> bool {
    load().mini_timer_enabled
}

pub fn save_mini_timer_enabled(enabled: bool) {
    update(|p| p.mini_timer_enabled = enabled);
}

pub fn load_mini_timer_auto_show() -> bool {
    load().mini_timer_auto_show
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

pub fn load_hooks() -> HooksPrefs {
    load().hooks
}

pub fn save_global_hooks(global: HookSet, timeout_secs: u32) {
    let normalized = global.normalized();
    let timeout = clamp_hook_timeout(timeout_secs);
    update(|p| {
        p.hooks.global = normalized;
        p.hooks.timeout_secs = timeout;
    });
}

pub fn load_block_hooks(block_id: &str) -> HookSet {
    load()
        .hooks
        .blocks
        .get(block_id)
        .cloned()
        .unwrap_or_default()
}

pub fn save_block_hooks(block_id: &str, hooks: HookSet) {
    let normalized = hooks.normalized();
    update(|p| {
        if normalized.is_empty() {
            p.hooks.blocks.remove(block_id);
        } else {
            p.hooks.blocks.insert(block_id.to_string(), normalized);
        }
    });
}

pub fn remove_block_hooks(block_id: &str) {
    update(|p| {
        p.hooks.blocks.remove(block_id);
    });
}

pub fn load_global_shortcut() -> GlobalShortcutPrefs {
    load().global_shortcut.normalized()
}

pub fn save_global_shortcut(shortcut: GlobalShortcutPrefs) {
    let normalized = shortcut.normalized();
    update(|p| {
        p.global_shortcut = normalized;
    });
}

pub fn load_dnd() -> DndPrefs {
    load().dnd
}

pub fn save_dnd(dnd: DndPrefs) {
    update(|p| {
        p.dnd = dnd;
    });
}

pub fn load_window() -> Option<WindowPrefs> {
    load().window
}

pub fn save_window(window: WindowPrefs) {
    update(|p| p.window = Some(window));
}

pub fn save_dnd_held(by: Option<DndBackendKind>) {
    update(|p| p.dnd_held = by);
}

pub fn load_audio() -> AudioPrefs {
    load().audio.normalized()
}

pub fn save_audio(audio: AudioPrefs) {
    let normalized = audio.normalized();
    update(|p| {
        p.audio = normalized;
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
            hooks: HooksPrefs::default(),
            global_shortcut: GlobalShortcutPrefs::default(),
            dnd: DndPrefs::default(),
            dnd_held: None,
            audio: AudioPrefs::default(),
            setup_checklist_dismissed: false,
            mini_timer_enabled: false,
            mini_timer_auto_show: false,
            window: None,
        };
        assert_eq!(prefs.last_start(), (Some("deep-work".into()), 45));

        let out_of_range = GuiPrefs {
            show_timer: true,
            last_block_id: Some("deep-work".into()),
            last_duration_minutes: Some(0),
            hooks: HooksPrefs::default(),
            global_shortcut: GlobalShortcutPrefs::default(),
            dnd: DndPrefs::default(),
            dnd_held: None,
            audio: AudioPrefs::default(),
            setup_checklist_dismissed: false,
            mini_timer_enabled: false,
            mini_timer_auto_show: false,
            window: None,
        };
        assert_eq!(
            out_of_range.last_start(),
            (Some("deep-work".into()), MIN_DURATION_MINUTES)
        );
    }

    #[test]
    fn hooks_round_trip_in_settings_json_and_preserve_existing_prefs() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false}"#).unwrap();

        update_at(&path, |p| {
            p.hooks.timeout_secs = clamp_hook_timeout(15);
            p.hooks.global = HookSet {
                block_started: "  notify-send start  ".into(),
                block_ended: "notify-send end".into(),
                break_started: String::new(),
                break_ended: String::new(),
            }
            .normalized();
            p.hooks.blocks.insert(
                "b-1".into(),
                HookSet {
                    block_started: "echo block-start".into(),
                    ..HookSet::default()
                },
            );
        });

        let loaded = load_from(&path);
        assert!(!loaded.show_timer);
        assert_eq!(loaded.hooks.effective_timeout_secs(), 15);
        assert_eq!(
            loaded.hooks.global.command_for("block_started"),
            Some("notify-send start")
        );
        assert_eq!(
            loaded.hooks.global.command_for("block_ended"),
            Some("notify-send end")
        );
        assert_eq!(loaded.hooks.global.command_for("break_started"), None);
        assert_eq!(
            loaded
                .hooks
                .blocks
                .get("b-1")
                .and_then(|h| h.command_for("block_started")),
            Some("echo block-start")
        );

        cleanup(&path);
    }

    #[test]
    fn global_shortcut_defaults_and_backward_compatible_deserialization() {
        let legacy: GuiPrefs = serde_json::from_str(r#"{"show_timer":false}"#).unwrap();
        assert!(!legacy.show_timer);
        assert_eq!(legacy.global_shortcut, GlobalShortcutPrefs::default());
        assert!(!legacy.global_shortcut.enabled);
        assert_eq!(legacy.global_shortcut.block_id, None);
        assert_eq!(legacy.global_shortcut.duration_minutes, None);
        assert_eq!(
            legacy.global_shortcut.accelerator,
            DEFAULT_GLOBAL_SHORTCUT_ACCEL
        );

        let partial: GuiPrefs =
            serde_json::from_str(r#"{"global_shortcut":{"enabled":true}}"#).unwrap();
        assert!(partial.global_shortcut.enabled);
        assert_eq!(
            partial.global_shortcut.accelerator,
            DEFAULT_GLOBAL_SHORTCUT_ACCEL
        );
        assert_eq!(
            partial.global_shortcut.effective_duration_minutes(Some(35)),
            35
        );
        assert_eq!(
            partial.global_shortcut.effective_duration_minutes(None),
            DEFAULT_DURATION_MINUTES
        );
    }

    #[test]
    fn global_shortcut_round_trips_in_settings_json() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false}"#).unwrap();

        update_at(&path, |p| {
            p.global_shortcut = GlobalShortcutPrefs {
                enabled: true,
                block_id: Some("  work-block  ".into()),
                duration_minutes: Some(0),
                accelerator: " <Control><Shift>f ".into(),
            }
            .normalized();
        });

        let loaded = load_from(&path);
        assert!(!loaded.show_timer);
        assert!(loaded.global_shortcut.enabled);
        assert_eq!(
            loaded.global_shortcut.block_id.as_deref(),
            Some("work-block")
        );
        assert_eq!(
            loaded.global_shortcut.duration_minutes,
            Some(MIN_DURATION_MINUTES)
        );
        assert_eq!(loaded.global_shortcut.accelerator, "<Control><Shift>f");

        cleanup(&path);
    }

    #[test]
    fn setup_checklist_dismissed_defaults_false_for_old_files_and_round_trips_true() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false,"last_duration_minutes":30}"#).unwrap();

        let loaded = load_from(&path);
        assert!(!loaded.setup_checklist_dismissed);
        assert!(!loaded.show_timer);
        assert_eq!(loaded.last_duration_minutes, Some(30));

        update_at(&path, |p| {
            p.setup_checklist_dismissed = true;
        });
        let updated = load_from(&path);
        assert!(updated.setup_checklist_dismissed);
        assert!(!updated.show_timer);
        assert_eq!(updated.last_duration_minutes, Some(30));

        cleanup(&path);
    }

    #[test]
    fn mini_timer_prefs_default_false_for_legacy_files_and_round_trip() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":true,"last_duration_minutes":45}"#).unwrap();

        let loaded = load_from(&path);
        assert!(!loaded.mini_timer_enabled);
        assert!(!loaded.mini_timer_auto_show);
        assert!(loaded.show_timer);
        assert_eq!(loaded.last_duration_minutes, Some(45));

        update_at(&path, |p| {
            p.mini_timer_enabled = true;
            p.mini_timer_auto_show = true;
        });
        let updated = load_from(&path);
        assert!(updated.mini_timer_enabled);
        assert!(updated.mini_timer_auto_show);
        assert!(updated.show_timer);
        assert_eq!(updated.last_duration_minutes, Some(45));

        update_at(&path, |p| {
            p.mini_timer_enabled = false;
        });
        let toggled = load_from(&path);
        assert!(!toggled.mini_timer_enabled);
        assert!(toggled.mini_timer_auto_show);

        cleanup(&path);
    }

    #[test]
    fn dnd_prefs_default_backward_compatible_and_round_trip() {
        let legacy: GuiPrefs = serde_json::from_str(r#"{"show_timer":false}"#).unwrap();
        assert!(!legacy.show_timer);
        assert_eq!(legacy.dnd, DndPrefs::default());
        assert!(!legacy.dnd.enabled);
        assert!(!legacy.dnd.pause_during_breaks);

        let partial: GuiPrefs = serde_json::from_str(r#"{"dnd":{"enabled":true}}"#).unwrap();
        assert!(partial.dnd.enabled);
        assert!(!partial.dnd.pause_during_breaks);

        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false,"last_duration_minutes":30}"#).unwrap();

        update_at(&path, |p| {
            p.dnd = DndPrefs {
                enabled: true,
                pause_during_breaks: true,
            };
        });

        let loaded = load_from(&path);
        assert!(!loaded.show_timer);
        assert_eq!(loaded.last_duration_minutes, Some(30));
        assert!(loaded.dnd.enabled);
        assert!(loaded.dnd.pause_during_breaks);

        cleanup(&path);
    }

    #[test]
    fn audio_prefs_default_for_legacy_files_and_partial_objects() {
        let legacy: GuiPrefs =
            serde_json::from_str(r#"{"show_timer":false,"last_duration_minutes":25}"#).unwrap();
        assert!(!legacy.show_timer);
        assert_eq!(legacy.audio, AudioPrefs::default());
        assert!(legacy.audio.chimes_enabled);
        assert_eq!(legacy.audio.chime_tone, ChimeTone::Gentle);
        assert_eq!(legacy.audio.chime_volume, DEFAULT_CHIME_VOLUME);
        assert_eq!(legacy.audio.ambient_sound, AmbientSound::BrownNoise);
        assert_eq!(legacy.audio.ambient_volume, DEFAULT_AMBIENT_VOLUME);
        assert!(!legacy.audio.ambient_auto_play);
        assert!(!legacy.audio.muted);

        let partial: GuiPrefs = serde_json::from_str(
            r#"{"audio":{"chime_tone":"marimba","ambient_auto_play":true,"chime_volume":150}}"#,
        )
        .unwrap();
        let normalized = partial.audio.normalized();
        assert!(normalized.chimes_enabled);
        assert_eq!(normalized.chime_tone, ChimeTone::Marimba);
        assert_eq!(normalized.chime_volume, MAX_AUDIO_VOLUME);
        assert_eq!(normalized.ambient_sound, AmbientSound::BrownNoise);
        assert_eq!(normalized.ambient_volume, DEFAULT_AMBIENT_VOLUME);
        assert!(normalized.ambient_auto_play);
        assert!(!normalized.muted);
    }

    #[test]
    fn audio_prefs_round_trip_in_settings_json() {
        let path = temp_settings_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"show_timer":false}"#).unwrap();

        update_at(&path, |p| {
            p.audio = AudioPrefs {
                chimes_enabled: false,
                chime_tone: ChimeTone::Crisp,
                chime_volume: 90,
                ambient_sound: AmbientSound::SoftRain,
                ambient_volume: 55,
                ambient_auto_play: true,
                muted: true,
            }
            .normalized();
        });

        let loaded = load_from(&path);
        assert!(!loaded.show_timer);
        assert!(!loaded.audio.chimes_enabled);
        assert_eq!(loaded.audio.chime_tone, ChimeTone::Crisp);
        assert_eq!(loaded.audio.chime_volume, 90);
        assert_eq!(loaded.audio.ambient_sound, AmbientSound::SoftRain);
        assert_eq!(loaded.audio.ambient_volume, 55);
        assert!(loaded.audio.ambient_auto_play);
        assert!(loaded.audio.muted);

        cleanup(&path);
    }
}
