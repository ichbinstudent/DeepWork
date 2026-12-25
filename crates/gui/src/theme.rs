//! Theme-aware contrast tokens for Adwaita Light and Dark themes.
//!
//! All custom Cairo widgets and block palette lookups draw from these constants
//! so that both runtime rendering and headless CI contrast tests share a single
//! source of truth.

/// All eight block color names supported by DeepWork.
pub const BLOCK_COLOR_NAMES: [&str; 8] = [
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple",
];

/// Normalized Cairo alpha values (applied directly as the target alpha, without
/// multiplying by the widget foreground's inherent alpha, so Light's 0.80 fg
/// and Dark's 1.00 fg achieve consistent WCAG contrast).
pub const GRIDLINE_ALPHA: f64 = 0.45;
pub const BASELINE_ALPHA: f64 = 0.48;
pub const RING_TRACK_ALPHA: f64 = 0.48;
pub const CELL_BORDER_ALPHA: f64 = 0.48;
pub const FILLED_CELL_STROKE_ALPHA: f64 = 0.85;
/// Only a guide inside a cell whose border already meets the contrast minimum.
pub const HALF_HOUR_MARK_ALPHA: f64 = 0.25;
pub const BAR_HIGHLIGHT_BORDER_ALPHA: f64 = 0.85;
pub const PREVIEW_BORDER_ALPHA: f64 = 0.85;
pub const ERASE_BORDER_ALPHA: f64 = 0.65;
pub const CAIRO_LABEL_ALPHA: f64 = 0.62;
pub const CAIRO_LABEL_HIGHLIGHT_ALPHA: f64 = 0.90;
pub const FOCUS_RING_ALPHA: f64 = 0.95;
pub const FOCUS_RING_WIDTH: f64 = 2.0;

/// CSS mixing percentages mirrored in `resources/style.css`.
#[cfg(test)]
pub const MUTED_FG_MIX_PCT: f64 = 78.0;
#[cfg(test)]
pub const PILL_FG_MIX_PCT: f64 = 70.0;
#[cfg(test)]
pub const PILL_BG_MIX_PCT: f64 = 12.0;

type Rgb = (f64, f64, f64);

/// The halo and the core of the marker for the current time.
pub fn now_marker_colors(dark: bool) -> (Rgb, Rgb) {
    let rgb = |r: u8, g: u8, b: u8| {
        let part = |value| f64::from(value) / 255.0;
        (part(r), part(g), part(b))
    };
    if dark {
        (rgb(0x1d, 0x1d, 0x20), rgb(0xff, 0x6b, 0x6b))
    } else {
        (rgb(0xff, 0xff, 0xff), rgb(0xc0, 0x1c, 0x28))
    }
}

/// The colors of blocks for the light and the dark theme. Each has a contrast
/// of at least 3:1 against cards and the hero, also while it's active or frozen.
pub fn block_color_hex(name: &str, dark: bool) -> &'static str {
    let (on_light, on_dark) = match name {
        "teal" => ("#187a8c", "#45b5c9"),
        "green" => ("#1b8250", "#4bd492"),
        "yellow" => ("#996a00", "#f6c33b"),
        "orange" => ("#bc5200", "#ffa348"),
        "red" => ("#d41b24", "#ff6b6b"),
        "pink" => ("#c42d7e", "#f472b6"),
        "purple" => ("#8838a3", "#c874d6"),
        _ => ("#246fd1", "#62a0ea"),
    };
    if dark { on_dark } else { on_light }
}

/// Generate theme-aware CSS rules for the eight `.dot.<color>` swatches from
/// `block_color_hex` so CSS dots and color-picker radios match `Ring` colors.
pub fn dot_stylesheet(dark: bool) -> String {
    let rule = |name: &&str| {
        let color = block_color_hex(name, dark);
        format!(".dot.{name} {{ background: {color}; }}\n")
    };
    BLOCK_COLOR_NAMES.iter().map(rule).collect()
}

#[cfg(test)]
mod tests;
