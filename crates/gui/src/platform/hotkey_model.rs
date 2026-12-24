//! Cross-platform global hotkey model, accelerator parsing/validation, and target resolution.

use std::fmt;

use deepwork_core::protocol::Status;
use gtk::gdk;

use crate::prefs::GuiPrefs;

/// How global hotkeys are configured on the current OS/desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyBackendKind {
    /// Linux XDG Desktop Portal (`org.freedesktop.portal.GlobalShortcuts`).
    Portal,
    /// Native OS registration configured inside Settings (Windows `RegisterHotKey`).
    InAppRecorder,
    /// Platform has no global hotkey backend yet.
    Unsupported,
}

/// Live registration and availability state reported by the OS hotkey backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyStatus {
    pub backend: HotkeyBackendKind,
    pub available: bool,
    pub registered: bool,
    /// Human-readable trigger reported by the OS/portal or formatted from the active accelerator.
    pub trigger_description: Option<String>,
    /// Status, hint, or error message displayed inline in Settings.
    pub detail: Option<String>,
    pub is_error: bool,
}

impl HotkeyStatus {
    #[cfg_attr(any(target_os = "linux", windows), allow(dead_code))]
    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self {
            backend: HotkeyBackendKind::Unsupported,
            available: false,
            registered: false,
            trigger_description: None,
            detail: Some(detail.into()),
            is_error: false,
        }
    }
}

/// Modifier keys for a global hotkey.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

impl HotkeyModifiers {
    /// True if at least one non-Shift modifier is active (prevents hijacking normal typing).
    pub fn has_primary_modifier(self) -> bool {
        self.ctrl || self.alt || self.super_key
    }
}

/// Supported primary keys for global hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKey {
    Letter(char),
    Digit(char),
    Function(u8),
    Space,
    Return,
    Tab,
    Backspace,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Insert,
    Delete,
}

impl HotkeyKey {
    fn from_name(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.len() == 1 {
            let ch = trimmed.chars().next()?;
            if ch.is_ascii_alphabetic() {
                return Some(Self::Letter(ch.to_ascii_uppercase()));
            }
            if ch.is_ascii_digit() {
                return Some(Self::Digit(ch));
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(num) = lower.strip_prefix('f')
            && let Ok(n) = num.parse::<u8>()
            && (1..=12).contains(&n)
        {
            return Some(Self::Function(n));
        }
        match lower.as_str() {
            "space" => Some(Self::Space),
            "return" | "enter" => Some(Self::Return),
            "tab" => Some(Self::Tab),
            "backspace" => Some(Self::Backspace),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "page_up" | "pageup" | "page up" => Some(Self::PageUp),
            "page_down" | "pagedown" | "page down" => Some(Self::PageDown),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "insert" => Some(Self::Insert),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn from_gdk(key: gdk::Key) -> Option<Self> {
        if let Some(ch) = key.to_unicode() {
            if ch.is_ascii_alphabetic() {
                return Some(Self::Letter(ch.to_ascii_uppercase()));
            }
            if ch.is_ascii_digit() {
                return Some(Self::Digit(ch));
            }
            if ch == ' ' {
                return Some(Self::Space);
            }
        }
        match key {
            gdk::Key::F1 => Some(Self::Function(1)),
            gdk::Key::F2 => Some(Self::Function(2)),
            gdk::Key::F3 => Some(Self::Function(3)),
            gdk::Key::F4 => Some(Self::Function(4)),
            gdk::Key::F5 => Some(Self::Function(5)),
            gdk::Key::F6 => Some(Self::Function(6)),
            gdk::Key::F7 => Some(Self::Function(7)),
            gdk::Key::F8 => Some(Self::Function(8)),
            gdk::Key::F9 => Some(Self::Function(9)),
            gdk::Key::F10 => Some(Self::Function(10)),
            gdk::Key::F11 => Some(Self::Function(11)),
            gdk::Key::F12 => Some(Self::Function(12)),
            gdk::Key::space => Some(Self::Space),
            gdk::Key::Return | gdk::Key::KP_Enter => Some(Self::Return),
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => Some(Self::Tab),
            gdk::Key::BackSpace => Some(Self::Backspace),
            gdk::Key::Home => Some(Self::Home),
            gdk::Key::End => Some(Self::End),
            gdk::Key::Page_Up => Some(Self::PageUp),
            gdk::Key::Page_Down => Some(Self::PageDown),
            gdk::Key::Up => Some(Self::Up),
            gdk::Key::Down => Some(Self::Down),
            gdk::Key::Left => Some(Self::Left),
            gdk::Key::Right => Some(Self::Right),
            gdk::Key::Insert => Some(Self::Insert),
            gdk::Key::Delete => Some(Self::Delete),
            _ => None,
        }
    }

    fn gtk_name(self) -> String {
        match self {
            Self::Letter(c) => c.to_ascii_lowercase().to_string(),
            Self::Digit(c) => c.to_string(),
            Self::Function(n) => format!("F{n}"),
            Self::Space => "space".to_string(),
            Self::Return => "Return".to_string(),
            Self::Tab => "Tab".to_string(),
            Self::Backspace => "BackSpace".to_string(),
            Self::Home => "Home".to_string(),
            Self::End => "End".to_string(),
            Self::PageUp => "Page_Up".to_string(),
            Self::PageDown => "Page_Down".to_string(),
            Self::Up => "Up".to_string(),
            Self::Down => "Down".to_string(),
            Self::Left => "Left".to_string(),
            Self::Right => "Right".to_string(),
            Self::Insert => "Insert".to_string(),
            Self::Delete => "Delete".to_string(),
        }
    }

    fn display_name(self) -> String {
        match self {
            Self::Letter(c) => c.to_string(),
            Self::Digit(c) => c.to_string(),
            Self::Function(n) => format!("F{n}"),
            Self::Space => "Space".to_string(),
            Self::Return => "Enter".to_string(),
            Self::Tab => "Tab".to_string(),
            Self::Backspace => "Backspace".to_string(),
            Self::Home => "Home".to_string(),
            Self::End => "End".to_string(),
            Self::PageUp => "Page Up".to_string(),
            Self::PageDown => "Page Down".to_string(),
            Self::Up => "Up".to_string(),
            Self::Down => "Down".to_string(),
            Self::Left => "Left".to_string(),
            Self::Right => "Right".to_string(),
            Self::Insert => "Insert".to_string(),
            Self::Delete => "Delete".to_string(),
        }
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    fn win32_vk(self) -> u32 {
        match self {
            Self::Letter(c) => c as u32,              // 'A'..='Z' => 0x41..=0x5A
            Self::Digit(c) => c as u32,               // '0'..='9' => 0x30..=0x39
            Self::Function(n) => 0x6F + u32::from(n), // VK_F1 (0x70)..=VK_F12 (0x7B)
            Self::Space => 0x20,                      // VK_SPACE
            Self::Return => 0x0D,                     // VK_RETURN
            Self::Tab => 0x09,                        // VK_TAB
            Self::Backspace => 0x08,                  // VK_BACK
            Self::Home => 0x24,                       // VK_HOME
            Self::End => 0x23,                        // VK_END
            Self::PageUp => 0x21,                     // VK_PRIOR
            Self::PageDown => 0x22,                   // VK_NEXT
            Self::Up => 0x26,                         // VK_UP
            Self::Down => 0x28,                       // VK_DOWN
            Self::Left => 0x25,                       // VK_LEFT
            Self::Right => 0x27,                      // VK_RIGHT
            Self::Insert => 0x2D,                     // VK_INSERT
            Self::Delete => 0x2E,                     // VK_DELETE
        }
    }
}

/// Validated global hotkey combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: HotkeyModifiers,
    pub key: HotkeyKey,
}

impl ParsedHotkey {
    /// Canonical GTK accelerator string (e.g. `<Control><Alt>d`).
    pub fn to_gtk_accel(self) -> String {
        let mut out = String::new();
        if self.modifiers.ctrl {
            out.push_str("<Control>");
        }
        if self.modifiers.alt {
            out.push_str("<Alt>");
        }
        if self.modifiers.shift {
            out.push_str("<Shift>");
        }
        if self.modifiers.super_key {
            out.push_str("<Super>");
        }
        out.push_str(&self.key.gtk_name());
        out
    }

    /// Human-readable label for Settings (e.g. `Ctrl+Alt+D`).
    pub fn to_display_label(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.modifiers.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers.alt {
            parts.push("Alt".to_string());
        }
        if self.modifiers.shift {
            parts.push("Shift".to_string());
        }
        if self.modifiers.super_key {
            parts.push(if cfg!(windows) { "Win" } else { "Super" }.to_string());
        }
        parts.push(self.key.display_name());
        parts.join("+")
    }

    /// XDG Desktop Portal `GlobalShortcuts` preferred_trigger string (e.g. `CTRL+ALT+d`).
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub fn to_xdg_trigger(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.modifiers.ctrl {
            parts.push("CTRL".to_string());
        }
        if self.modifiers.alt {
            parts.push("ALT".to_string());
        }
        if self.modifiers.shift {
            parts.push("SHIFT".to_string());
        }
        if self.modifiers.super_key {
            parts.push("LOGO".to_string());
        }
        parts.push(self.key.gtk_name());
        parts.join("+")
    }

    /// Win32 `(fsModifiers, vk)` pair for `RegisterHotKey` (includes `MOD_NOREPEAT`).
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub fn to_win32(self) -> (u32, u32) {
        const MOD_ALT_BIT: u32 = 0x0001;
        const MOD_CONTROL_BIT: u32 = 0x0002;
        const MOD_SHIFT_BIT: u32 = 0x0004;
        const MOD_WIN_BIT: u32 = 0x0008;
        const MOD_NOREPEAT_BIT: u32 = 0x4000;

        let mut mods = MOD_NOREPEAT_BIT;
        if self.modifiers.alt {
            mods |= MOD_ALT_BIT;
        }
        if self.modifiers.ctrl {
            mods |= MOD_CONTROL_BIT;
        }
        if self.modifiers.shift {
            mods |= MOD_SHIFT_BIT;
        }
        if self.modifiers.super_key {
            mods |= MOD_WIN_BIT;
        }
        (mods, self.key.win32_vk())
    }
}

/// Errors returned when validating a global shortcut accelerator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyParseError {
    Empty,
    UnknownModifier(String),
    MissingModifier,
    MissingKey,
    UnsupportedKey(String),
}

impl fmt::Display for HotkeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "Shortcut cannot be empty."),
            Self::UnknownModifier(m) => write!(f, "Unknown modifier “{m}”."),
            Self::MissingModifier => {
                write!(f, "Include Ctrl, Alt, or Super/Win with your shortcut key.")
            }
            Self::MissingKey => write!(f, "Press a key together with a modifier."),
            Self::UnsupportedKey(k) => write!(f, "Key “{k}” is not supported for global hotkeys."),
        }
    }
}

fn apply_modifier_token(
    modifiers: &mut HotkeyModifiers,
    token: &str,
) -> Result<(), HotkeyParseError> {
    match token.trim().to_ascii_lowercase().as_str() {
        "control" | "ctrl" | "primary" => modifiers.ctrl = true,
        "alt" | "mod1" => modifiers.alt = true,
        "shift" => modifiers.shift = true,
        "super" | "meta" | "win" | "logo" | "mod4" => modifiers.super_key = true,
        other => return Err(HotkeyParseError::UnknownModifier(other.to_string())),
    }
    Ok(())
}

/// Parse and validate a GTK-style accelerator string such as `<Control><Alt>d`.
pub fn parse_accelerator(input: &str) -> Result<ParsedHotkey, HotkeyParseError> {
    let mut rest = input.trim();
    if rest.is_empty() {
        return Err(HotkeyParseError::Empty);
    }

    let mut modifiers = HotkeyModifiers::default();
    while let Some(after_open) = rest.strip_prefix('<') {
        let Some(close_idx) = after_open.find('>') else {
            return Err(HotkeyParseError::UnknownModifier(rest.to_string()));
        };
        let token = &after_open[..close_idx];
        apply_modifier_token(&mut modifiers, token)?;
        rest = after_open[close_idx + 1..].trim_start();
    }

    if rest.is_empty() {
        return Err(HotkeyParseError::MissingKey);
    }
    if !modifiers.has_primary_modifier() {
        return Err(HotkeyParseError::MissingModifier);
    }

    let key = HotkeyKey::from_name(rest)
        .ok_or_else(|| HotkeyParseError::UnsupportedKey(rest.to_string()))?;

    Ok(ParsedHotkey { modifiers, key })
}

/// Parse a human-readable `+`-delimited trigger string such as `Super+Shift+F` or `CTRL+ALT+d`.
pub fn parse_trigger_description(input: &str) -> Result<ParsedHotkey, HotkeyParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(HotkeyParseError::Empty);
    }

    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    let (modifier_parts, key_part) = parts.split_at(parts.len() - 1);

    let mut modifiers = HotkeyModifiers::default();
    for &token in modifier_parts {
        apply_modifier_token(&mut modifiers, token)?;
    }

    let key_raw = key_part[0];
    if key_raw.is_empty() || apply_modifier_token(&mut HotkeyModifiers::default(), key_raw).is_ok()
    {
        return Err(HotkeyParseError::MissingKey);
    }
    if !modifiers.has_primary_modifier() {
        return Err(HotkeyParseError::MissingModifier);
    }

    let key = HotkeyKey::from_name(key_raw)
        .ok_or_else(|| HotkeyParseError::UnsupportedKey(key_raw.to_string()))?;

    Ok(ParsedHotkey { modifiers, key })
}

/// Validate a live GDK key press for the in-app shortcut recorder.
pub fn hotkey_from_gdk(
    key: gdk::Key,
    mods: gdk::ModifierType,
) -> Result<ParsedHotkey, HotkeyParseError> {
    if is_modifier_key(key) {
        return Err(HotkeyParseError::MissingKey);
    }
    let modifiers = HotkeyModifiers {
        ctrl: mods.contains(gdk::ModifierType::CONTROL_MASK),
        alt: mods.contains(gdk::ModifierType::ALT_MASK),
        shift: mods.contains(gdk::ModifierType::SHIFT_MASK),
        super_key: mods.contains(gdk::ModifierType::SUPER_MASK)
            || mods.contains(gdk::ModifierType::META_MASK),
    };
    if !modifiers.has_primary_modifier() {
        return Err(HotkeyParseError::MissingModifier);
    }
    let parsed_key = HotkeyKey::from_gdk(key).ok_or_else(|| {
        HotkeyParseError::UnsupportedKey(
            key.name()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
        )
    })?;
    Ok(ParsedHotkey {
        modifiers,
        key: parsed_key,
    })
}

fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::ISO_Level3_Shift
            | gdk::Key::Caps_Lock
            | gdk::Key::Num_Lock
    )
}

/// Outcome of resolving which focus block and duration a triggered global hotkey should start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyTarget {
    Start {
        block_id: String,
        duration_minutes: u32,
    },
    ServiceOffline,
    NoBlocks,
    ConfiguredBlockMissing {
        configured_id: String,
    },
}

/// Resolve the target block and duration for a triggered global shortcut.
pub fn resolve_hotkey_target(status: Option<&Status>, prefs: &GuiPrefs) -> HotkeyTarget {
    let Some(status) = status else {
        return HotkeyTarget::ServiceOffline;
    };
    let duration_minutes = prefs
        .global_shortcut
        .effective_duration_minutes(prefs.last_duration_minutes);

    if let Some(configured_id) = prefs
        .global_shortcut
        .block_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if status.blocks.iter().any(|b| b.id == configured_id) {
            return HotkeyTarget::Start {
                block_id: configured_id.to_string(),
                duration_minutes,
            };
        }
        return HotkeyTarget::ConfiguredBlockMissing {
            configured_id: configured_id.to_string(),
        };
    }

    if let Some(last_id) = prefs.last_block_id.as_deref()
        && status.blocks.iter().any(|b| b.id == last_id)
    {
        return HotkeyTarget::Start {
            block_id: last_id.to_string(),
            duration_minutes,
        };
    }

    if let Some(first) = status.blocks.first() {
        return HotkeyTarget::Start {
            block_id: first.id.clone(),
            duration_minutes,
        };
    }

    HotkeyTarget::NoBlocks
}

#[cfg(test)]
mod tests;
