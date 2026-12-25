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

/// Halo-cased current time ("now") marker RGB colors: `(halo, core)`.
pub const NOW_MARKER_LIGHT: ((f64, f64, f64), (f64, f64, f64)) = (
    (1.0, 1.0, 1.0), // #ffffff halo
    (
        0xc0 as f64 / 255.0,
        0x1c as f64 / 255.0,
        0x28 as f64 / 255.0,
    ), // #c01c28 core
);

pub const NOW_MARKER_DARK: ((f64, f64, f64), (f64, f64, f64)) = (
    (
        0x1d as f64 / 255.0,
        0x1d as f64 / 255.0,
        0x20 as f64 / 255.0,
    ), // #1d1d20 halo
    (1.0, 0x6b as f64 / 255.0, 0x6b as f64 / 255.0), // #ff6b6b core
);

pub fn now_marker_colors(dark: bool) -> ((f64, f64, f64), (f64, f64, f64)) {
    if dark {
        NOW_MARKER_DARK
    } else {
        NOW_MARKER_LIGHT
    }
}

/// Accessible Adwaita Light and Dark hex colors for the eight block colors.
/// Every color passes >= 3.0:1 against card, `.hero.active`, and `.hero.frozen`
/// surfaces in its corresponding theme.
pub fn block_color_hex(name: &str, dark: bool) -> &'static str {
    if dark {
        match name {
            "teal" => "#45b5c9",
            "green" => "#4bd492",
            "yellow" => "#f6c33b",
            "orange" => "#ffa348",
            "red" => "#ff6b6b",
            "pink" => "#f472b6",
            "purple" => "#c874d6",
            _ => "#62a0ea",
        }
    } else {
        match name {
            "teal" => "#187a8c",
            "green" => "#1b8250",
            "yellow" => "#996a00",
            "orange" => "#bc5200",
            "red" => "#d41b24",
            "pink" => "#c42d7e",
            "purple" => "#8838a3",
            _ => "#246fd1",
        }
    }
}

/// Generate theme-aware CSS rules for the eight `.dot.<color>` swatches from
/// `block_color_hex` so CSS dots and color-picker radios match `Ring` colors.
pub fn dot_stylesheet(dark: bool) -> String {
    let mut css = String::new();
    for name in BLOCK_COLOR_NAMES {
        css.push_str(&format!(
            ".dot.{name} {{ background: {}; }}\n",
            block_color_hex(name, dark)
        ));
    }
    css
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN_TEXT_CONTRAST: f64 = 4.5;
    const MIN_GRAPHIC_CONTRAST: f64 = 3.0;

    type Rgb = (f64, f64, f64);

    fn hex(s: &str) -> Rgb {
        let s = s.strip_prefix('#').expect("hex color");
        let r = u8::from_str_radix(&s[0..2], 16).unwrap() as f64 / 255.0;
        let g = u8::from_str_radix(&s[2..4], 16).unwrap() as f64 / 255.0;
        let b = u8::from_str_radix(&s[4..6], 16).unwrap() as f64 / 255.0;
        (r, g, b)
    }

    fn srgb_to_linear(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb(c: f64) -> f64 {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    fn relative_luminance((r, g, b): Rgb) -> f64 {
        0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
    }

    fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Standard sRGB source-over alpha compositing (`fg` at `alpha` over opaque `bg`).
    fn blend(fg: Rgb, alpha: f64, bg: Rgb) -> Rgb {
        (
            fg.0 * alpha + bg.0 * (1.0 - alpha),
            fg.1 * alpha + bg.1 * (1.0 - alpha),
            fg.2 * alpha + bg.2 * (1.0 - alpha),
        )
    }

    /// CSS `color-mix(in srgb, c1 p1%, c2)` with premultiplied alpha.
    fn css_color_mix((c1, a1): (Rgb, f64), p1_pct: f64, (c2, a2): (Rgb, f64)) -> (Rgb, f64) {
        let p1 = p1_pct / 100.0;
        let p2 = 1.0 - p1;
        let a = p1 * a1 + p2 * a2;
        if a <= 0.0 {
            return ((0.0, 0.0, 0.0), 0.0);
        }
        (
            (
                (p1 * a1 * c1.0 + p2 * a2 * c2.0) / a,
                (p1 * a1 * c1.1 + p2 * a2 * c2.1) / a,
                (p1 * a1 * c1.2 + p2 * a2 * c2.2) / a,
            ),
            a,
        )
    }

    fn srgb_to_oklab((r, g, b): Rgb) -> (f64, f64, f64) {
        let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        (
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        )
    }

    fn oklab_to_srgb((l_ok, a, b): (f64, f64, f64)) -> Rgb {
        let l_ = l_ok + 0.3963377774 * a + 0.2158037573 * b;
        let m_ = l_ok - 0.1055613458 * a - 0.0638541728 * b;
        let s_ = l_ok - 0.0894841775 * a - 1.2914855480 * b;
        let (l, m, s) = (l_.powi(3), m_.powi(3), s_.powi(3));
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let b_ = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
        (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b_))
    }

    /// Libadwaita 1.7 standalone semantic color formula:
    /// Light: `oklab(from <bg> min(l, 0.5) a b)`
    /// Dark:  `oklab(from <bg> max(l, 0.85) a b)`
    fn adw_standalone(bg: Rgb, dark: bool) -> Rgb {
        let (l, a, b) = srgb_to_oklab(bg);
        let l = if dark { l.max(0.85) } else { l.min(0.5) };
        oklab_to_srgb((l, a, b))
    }

    struct ThemeTokens {
        name: &'static str,
        dark: bool,
        window_bg: Rgb,
        card_bg: Rgb,
        dialog_bg: Rgb,
        fg_rgb: Rgb,
        fg_alpha: f64,
        accent_bg: Rgb,
        warning_bg: Rgb,
        success_bg: Rgb,
    }

    impl ThemeTokens {
        fn light() -> Self {
            Self {
                name: "Adwaita Light",
                dark: false,
                window_bg: hex("#fafafb"),
                card_bg: hex("#ffffff"),
                dialog_bg: hex("#fafafb"),
                fg_rgb: hex("#000006"),
                fg_alpha: 0.80,
                accent_bg: hex("#3584e4"),
                warning_bg: hex("#e5a50a"),
                success_bg: hex("#2ec27e"),
            }
        }

        fn dark() -> Self {
            let window_bg = hex("#222226");
            Self {
                name: "Adwaita Dark",
                dark: true,
                window_bg,
                card_bg: blend((1.0, 1.0, 1.0), 0.08, window_bg),
                dialog_bg: hex("#36363a"),
                fg_rgb: (1.0, 1.0, 1.0),
                fg_alpha: 1.0,
                accent_bg: hex("#3584e4"),
                warning_bg: hex("#cd9309"),
                success_bg: hex("#26a269"),
            }
        }

        fn hero_active_bg(&self) -> Rgb {
            blend(self.accent_bg, 0.16, self.card_bg)
        }

        fn hero_frozen_bg(&self) -> Rgb {
            blend(hex("#3584e4"), 0.22, self.card_bg)
        }

        fn all_themes() -> [Self; 2] {
            [Self::light(), Self::dark()]
        }
    }

    fn assert_min_contrast(label: &str, ratio: f64, min: f64) {
        assert!(
            ratio >= min,
            "{label} contrast {ratio:.2}:1 is below WCAG 2.2 minimum {min:.1}:1"
        );
    }

    #[test]
    fn muted_text_and_captions_meet_wcag_aa() {
        for t in ThemeTokens::all_themes() {
            let eff_alpha = t.fg_alpha * (MUTED_FG_MIX_PCT / 100.0);
            for (surface_name, surface) in [
                ("card", t.card_bg),
                ("window", t.window_bg),
                ("dialog", t.dialog_bg),
                ("hero.active", t.hero_active_bg()),
                ("hero.frozen", t.hero_frozen_bg()),
            ] {
                let fg = blend(t.fg_rgb, eff_alpha, surface);
                let ratio = contrast_ratio(fg, surface);
                assert_min_contrast(
                    &format!("{} muted/caption on {}", t.name, surface_name),
                    ratio,
                    MIN_TEXT_CONTRAST,
                );
            }
        }
    }

    #[test]
    fn status_pills_meet_wcag_aa() {
        for t in ThemeTokens::all_themes() {
            let fg_token = (t.fg_rgb, t.fg_alpha);
            for (pill_name, sem_bg) in [
                ("active", t.accent_bg),
                ("locked", t.warning_bg),
                ("break", t.success_bg),
            ] {
                let sem_fg = adw_standalone(sem_bg, t.dark);
                let pill_bg = blend(sem_bg, PILL_BG_MIX_PCT / 100.0, t.card_bg);
                let (mix_rgb, mix_alpha) = css_color_mix((sem_fg, 1.0), PILL_FG_MIX_PCT, fg_token);
                let rendered_fg = blend(mix_rgb, mix_alpha, pill_bg);
                let ratio = contrast_ratio(rendered_fg, pill_bg);
                assert_min_contrast(
                    &format!("{} .pill-label.{}", t.name, pill_name),
                    ratio,
                    MIN_TEXT_CONTRAST,
                );
            }
        }
    }

    #[test]
    fn color_choice_checked_ring_meets_non_text_contrast() {
        for t in ThemeTokens::all_themes() {
            let ring = blend(t.fg_rgb, t.fg_alpha, t.card_bg);
            let ratio = contrast_ratio(ring, t.card_bg);
            assert_min_contrast(
                &format!("{} .color-choice:checked outer ring vs card gap", t.name),
                ratio,
                MIN_GRAPHIC_CONTRAST,
            );
        }
    }

    #[test]
    fn all_eight_block_colors_meet_non_text_contrast() {
        for t in ThemeTokens::all_themes() {
            for name in BLOCK_COLOR_NAMES {
                let c = hex(block_color_hex(name, t.dark));
                for (surface_name, surface) in [
                    ("card", t.card_bg),
                    ("hero.active", t.hero_active_bg()),
                    ("hero.frozen", t.hero_frozen_bg()),
                ] {
                    let ratio = contrast_ratio(c, surface);
                    assert_min_contrast(
                        &format!("{} block color '{}' on {}", t.name, name, surface_name),
                        ratio,
                        MIN_GRAPHIC_CONTRAST,
                    );
                }
            }
        }
    }

    #[test]
    fn cairo_labels_and_graphics_meet_wcag_aa() {
        for t in ThemeTokens::all_themes() {
            // Cairo text labels (BarChart axes, ScheduleGrid hour & day labels)
            for (name, alpha) in [
                ("normal label", CAIRO_LABEL_ALPHA),
                ("highlighted label", CAIRO_LABEL_HIGHLIGHT_ALPHA),
            ] {
                let fg = blend(t.fg_rgb, alpha, t.card_bg);
                let ratio = contrast_ratio(fg, t.card_bg);
                assert_min_contrast(
                    &format!("{} Cairo {}", t.name, name),
                    ratio,
                    MIN_TEXT_CONTRAST,
                );
            }

            // BarChart gridlines, baseline, bars, and highlighted bar border
            for (name, alpha) in [
                ("chart gridline", GRIDLINE_ALPHA),
                ("chart baseline", BASELINE_ALPHA),
                ("schedule empty cell border", CELL_BORDER_ALPHA),
                ("schedule paint preview border", PREVIEW_BORDER_ALPHA),
                ("schedule erase preview border", ERASE_BORDER_ALPHA),
            ] {
                let graphic = blend(t.fg_rgb, alpha, t.card_bg);
                let ratio = contrast_ratio(graphic, t.card_bg);
                assert_min_contrast(&format!("{} {}", t.name, name), ratio, MIN_GRAPHIC_CONTRAST);
            }

            // Full-opacity accent bars and filled schedule cells
            let bar_ratio = contrast_ratio(t.accent_bg, t.card_bg);
            assert_min_contrast(
                &format!("{} accent bar / filled schedule cell", t.name),
                bar_ratio,
                MIN_GRAPHIC_CONTRAST,
            );

            // Highlighted bar border against accent bar fill
            let bar_border = blend(t.fg_rgb, BAR_HIGHLIGHT_BORDER_ALPHA, t.accent_bg);
            let border_vs_bar = contrast_ratio(bar_border, t.accent_bg);
            assert_min_contrast(
                &format!("{} highlighted bar border vs accent fill", t.name),
                border_vs_bar,
                MIN_GRAPHIC_CONTRAST,
            );

            // Filled schedule cell inner border and locked-cell diagonal hatching against accent fill
            let filled_stroke = blend(t.fg_rgb, FILLED_CELL_STROKE_ALPHA, t.accent_bg);
            let filled_stroke_ratio = contrast_ratio(filled_stroke, t.accent_bg);
            assert_min_contrast(
                &format!("{} filled schedule cell stroke vs accent fill", t.name),
                filled_stroke_ratio,
                MIN_GRAPHIC_CONTRAST,
            );

            // Ring track on card, hero.active, and hero.frozen
            for (surface_name, surface) in [
                ("card", t.card_bg),
                ("hero.active", t.hero_active_bg()),
                ("hero.frozen", t.hero_frozen_bg()),
            ] {
                let track = blend(t.fg_rgb, RING_TRACK_ALPHA, surface);
                let ratio = contrast_ratio(track, surface);
                assert_min_contrast(
                    &format!("{} ring track on {}", t.name, surface_name),
                    ratio,
                    MIN_GRAPHIC_CONTRAST,
                );
            }

            // ScheduleGrid halo-cased "now" marker
            let (halo, core) = now_marker_colors(t.dark);
            assert_min_contrast(
                &format!("{} now marker core vs halo", t.name),
                contrast_ratio(core, halo),
                MIN_GRAPHIC_CONTRAST,
            );
            assert_min_contrast(
                &format!("{} now marker halo vs filled cell", t.name),
                contrast_ratio(halo, t.accent_bg),
                MIN_GRAPHIC_CONTRAST,
            );
            assert_min_contrast(
                &format!("{} now marker core vs card", t.name),
                contrast_ratio(core, t.card_bg),
                MIN_GRAPHIC_CONTRAST,
            );
        }
    }

    #[test]
    fn focus_ring_meets_non_text_contrast() {
        const {
            assert!(
                FOCUS_RING_WIDTH >= 2.0,
                "focus ring width must be at least 2px (WCAG 2.2 SC 2.4.13)"
            );
        }
        for t in ThemeTokens::all_themes() {
            for (surface_name, surface) in [
                ("card", t.card_bg),
                ("hero.active", t.hero_active_bg()),
                ("hero.frozen", t.hero_frozen_bg()),
            ] {
                let ring = blend(t.fg_rgb, FOCUS_RING_ALPHA, surface);
                let ratio = contrast_ratio(ring, surface);
                assert_min_contrast(
                    &format!("{} focus ring on {}", t.name, surface_name),
                    ratio,
                    MIN_GRAPHIC_CONTRAST,
                );
            }
        }
    }

    #[test]
    fn stylesheet_uses_accessible_contrast_rules() {
        let css = include_str!("../resources/style.css");
        assert!(
            css.contains("--dw-muted-fg-color"),
            "style.css must define --dw-muted-fg-color"
        );
        assert!(
            css.contains(".muted-text"),
            "style.css must define .muted-text"
        );
        assert!(
            !css.contains("opacity: 0.6;"),
            "style.css must not use low opacity: 0.6 on text rules"
        );
        assert!(
            css.contains("inset 0 0 0 2px var(--window-fg-color)")
                && css.contains("inset 0 0 0 4px var(--card-bg-color)"),
            ".color-choice:checked must draw a high-contrast outer ring with a card-colored gap"
        );
        for name in BLOCK_COLOR_NAMES {
            assert!(
                !css.contains(&format!(".dot.{name}")),
                "style.css must not hardcode .dot.{name}; use theme::dot_stylesheet instead"
            );
        }
    }

    #[test]
    fn dot_stylesheet_matches_block_color_hex() {
        for dark in [false, true] {
            let css = dot_stylesheet(dark);
            for name in BLOCK_COLOR_NAMES {
                let expected = format!(
                    ".dot.{name} {{ background: {}; }}",
                    block_color_hex(name, dark)
                );
                assert!(
                    css.contains(&expected),
                    "dot_stylesheet(dark={dark}) missing rule: {expected}"
                );
            }
        }
    }

    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read gui src dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn no_gtk_label_uses_dim_label() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        files.sort();
        assert!(!files.is_empty(), "expected GUI source files");

        for path in files {
            if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
                continue;
            }
            let content = std::fs::read_to_string(&path).expect("read gui source");
            let lines: Vec<&str> = content.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                if line.trim_start().starts_with("#[cfg(test)]") {
                    break;
                }
                let class = if line.contains("\"dim-label\"") {
                    "dim-label"
                } else if line.contains("\"dimmed\"") {
                    "dimmed"
                } else {
                    continue;
                };
                let start = idx.saturating_sub(8);
                let context = lines[start..=idx].join("\n");
                let is_decorative_presentation_image = context.contains("gtk::Image::builder()")
                    && context.contains("AccessibleRole::Presentation")
                    && !context.contains("gtk::Label");
                assert!(
                    is_decorative_presentation_image,
                    "{}:{} applies \"{class}\" outside a decorative Presentation gtk::Image; use \"muted-text\" on labels instead",
                    path.display(),
                    idx + 1
                );
            }
        }
    }
}
