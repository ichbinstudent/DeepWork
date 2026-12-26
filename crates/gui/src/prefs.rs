//! Persistent GUI preferences stored in `settings.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(not(test))]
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
    pub semantic_coach: bool,
    /// Whether the coach has introduced itself.
    pub coach_introduced: bool,
    /// Whether the mini timer comes up with what the coach says.
    pub coach_pops_up: bool,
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
            semantic_coach: false,
            coach_introduced: false,
            // Elsewhere a new window takes the keyboard, or opens behind others.
            coach_pops_up: cfg!(windows),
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

#[cfg(not(test))]
fn settings_path() -> PathBuf {
    glib::user_config_dir()
        .join("deepwork")
        .join("settings.json")
}

/// Tests leave the user's settings alone.
#[cfg(test)]
fn settings_path() -> PathBuf {
    use deepwork_core::testing::{TempDir, temp_dir};
    thread_local! {
        static FOLDER: TempDir = temp_dir();
    }
    FOLDER.with(|folder| folder.join("settings.json"))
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

pub fn save_mini_timer_auto_show(on: bool) {
    update(|p| p.mini_timer_auto_show = on);
}

pub fn load_semantic_coach() -> bool {
    load().semantic_coach
}

pub fn save_semantic_coach(on: bool) {
    update(|p| p.semantic_coach = on);
}

pub fn load_coach_pops_up() -> bool {
    load().coach_pops_up
}

pub fn save_coach_pops_up(on: bool) {
    update(|p| p.coach_pops_up = on);
}

pub fn load_coach_introduced() -> bool {
    load().coach_introduced
}

pub fn save_coach_introduced(introduced: bool) {
    update(|p| p.coach_introduced = introduced);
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
mod tests;
