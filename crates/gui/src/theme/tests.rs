use super::*;
use std::path::Path;

const TEXT: f64 = 4.5;
const GRAPHIC: f64 = 3.0;
const WHITE: Rgb = (1.0, 1.0, 1.0);

fn hex(color: &str) -> Rgb {
    let part = |at| u8::from_str_radix(&color[at..at + 2], 16).unwrap() as f64 / 255.0;
    (part(1), part(3), part(5))
}

fn map(c: Rgb, f: impl Fn(f64) -> f64) -> Rgb {
    (f(c.0), f(c.1), f(c.2))
}

fn dot(a: Rgb, b: Rgb) -> f64 {
    a.0 * b.0 + a.1 * b.1 + a.2 * b.2
}

fn to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let luminance = |c| dot(map(c, to_linear), (0.2126, 0.7152, 0.0722)) + 0.05;
    let (a, b) = (luminance(a), luminance(b));
    a.max(b) / a.min(b)
}

/// `fg` at `alpha` over the opaque `bg`.
fn blend(fg: Rgb, alpha: f64, bg: Rgb) -> Rgb {
    let mix = |fg, bg| fg * alpha + bg * (1.0 - alpha);
    (mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
}

/// libadwaita's color for text on the page in the color of `bg`: the same with
/// a lightness in Oklab of at most 0.5 (light) or at least 0.85 (dark).
fn standalone(bg: Rgb, dark: bool) -> Rgb {
    let bg = map(bg, to_linear);
    let lms = (
        dot(bg, (0.4122214708, 0.5363325363, 0.0514459929)).cbrt(),
        dot(bg, (0.2119034982, 0.6806995451, 0.1073969566)).cbrt(),
        dot(bg, (0.0883024619, 0.2817188376, 0.6299787005)).cbrt(),
    );
    let lightness = dot(lms, (0.2104542553, 0.7936177850, -0.0040720468));
    let lab = (
        if dark {
            lightness.max(0.85)
        } else {
            lightness.min(0.5)
        },
        dot(lms, (1.9779984951, -2.4285922050, 0.4505937099)),
        dot(lms, (0.0259040371, 0.7827717662, -0.8086757660)),
    );
    let lms = (
        dot(lab, (1.0, 0.3963377774, 0.2158037573)).powi(3),
        dot(lab, (1.0, -0.1055613458, -0.0638541728)).powi(3),
        dot(lab, (1.0, -0.0894841775, -1.2914855480)).powi(3),
    );
    let rgb = (
        dot(lms, (4.0767416621, -3.3077115913, 0.2309699292)),
        dot(lms, (-1.2684380046, 2.6097574011, -0.3413193965)),
        dot(lms, (-0.0041960863, -0.7034186147, 1.7076147010)),
    );
    map(rgb, from_linear)
}

/// Adwaita's colors in the light and the dark theme.
struct Theme {
    dark: bool,
    window: Rgb,
    card: Rgb,
    dialog: Rgb,
    fg: Rgb,
    fg_alpha: f64,
    accent: Rgb,
    warning: Rgb,
    success: Rgb,
}

impl Theme {
    fn both() -> [Self; 2] {
        let window = hex("#222226");
        let light = Self {
            dark: false,
            window: hex("#fafafb"),
            card: WHITE,
            dialog: hex("#fafafb"),
            fg: hex("#000006"),
            fg_alpha: 0.80,
            accent: hex("#3584e4"),
            warning: hex("#e5a50a"),
            success: hex("#2ec27e"),
        };
        let dark = Self {
            dark: true,
            window,
            card: blend(WHITE, 0.08, window),
            dialog: hex("#36363a"),
            fg: WHITE,
            fg_alpha: 1.0,
            accent: hex("#3584e4"),
            warning: hex("#cd9309"),
            success: hex("#26a269"),
        };
        [light, dark]
    }

    /// Cards, also as the hero while blocks run and while frozen.
    fn cards(&self) -> [Rgb; 3] {
        let blue = hex("#3584e4");
        [
            self.card,
            blend(self.accent, 0.16, self.card),
            blend(blue, 0.22, self.card),
        ]
    }
}

#[track_caller]
fn check(what: &str, color: Rgb, on: Rgb, min: f64) {
    let ratio = contrast(color, on);
    assert!(ratio >= min, "{what}: {ratio:.2}");
}

#[test]
fn texts_have_enough_contrast() {
    for t in Theme::both() {
        for surface in t.cards().into_iter().chain([t.window, t.dialog]) {
            let muted = blend(t.fg, t.fg_alpha * MUTED_FG_MIX_PCT / 100.0, surface);
            check("muted text", muted, surface, TEXT);
        }
        for (pill, color) in [
            ("active", t.accent),
            ("locked", t.warning),
            ("break", t.success),
        ] {
            // CSS: color-mix(in srgb, color 70%, foreground) with its alpha.
            let share = PILL_FG_MIX_PCT / 100.0;
            let alpha = share + (1.0 - share) * t.fg_alpha;
            let text = blend(standalone(color, t.dark), share / alpha, t.fg);
            let bg = blend(color, PILL_BG_MIX_PCT / 100.0, t.card);
            check(pill, blend(text, alpha, bg), bg, TEXT);
        }
        for alpha in [CAIRO_LABEL_ALPHA, CAIRO_LABEL_HIGHLIGHT_ALPHA] {
            check("chart label", blend(t.fg, alpha, t.card), t.card, TEXT);
        }
    }
}

#[test]
fn graphics_have_enough_contrast() {
    const { assert!(FOCUS_RING_WIDTH >= 2.0) };
    for t in Theme::both() {
        for (what, alpha) in [
            ("ring around the chosen color", t.fg_alpha),
            ("chart gridline", GRIDLINE_ALPHA),
            ("chart baseline", BASELINE_ALPHA),
            ("border of an empty cell", CELL_BORDER_ALPHA),
            ("border while painting", PREVIEW_BORDER_ALPHA),
            ("border while erasing", ERASE_BORDER_ALPHA),
        ] {
            check(what, blend(t.fg, alpha, t.card), t.card, GRAPHIC);
        }
        for (what, alpha) in [
            ("border of a highlighted bar", BAR_HIGHLIGHT_BORDER_ALPHA),
            ("stroke in a filled cell", FILLED_CELL_STROKE_ALPHA),
        ] {
            check(what, blend(t.fg, alpha, t.accent), t.accent, GRAPHIC);
        }
        check("bar", t.accent, t.card, GRAPHIC);
        for card in t.cards() {
            check(
                "ring track",
                blend(t.fg, RING_TRACK_ALPHA, card),
                card,
                GRAPHIC,
            );
            check(
                "focus ring",
                blend(t.fg, FOCUS_RING_ALPHA, card),
                card,
                GRAPHIC,
            );
            for name in BLOCK_COLOR_NAMES {
                check(name, hex(block_color_hex(name, t.dark)), card, GRAPHIC);
            }
        }
        let (halo, core) = now_marker_colors(t.dark);
        check("now marker in its halo", core, halo, GRAPHIC);
        check(
            "now marker's halo in a filled cell",
            halo,
            t.accent,
            GRAPHIC,
        );
        check("now marker", core, t.card, GRAPHIC);
    }
}

#[test]
fn stylesheet_follows_the_contrast_rules() {
    let css = include_str!("../../resources/style.css");
    for rule in [
        "--dw-muted-fg-color",
        ".muted-text",
        "inset 0 0 0 2px var(--window-fg-color)",
        "inset 0 0 0 4px var(--card-bg-color)",
    ] {
        assert!(css.contains(rule), "{rule}");
    }
    assert!(!css.contains("opacity: 0.6;"));
    for name in BLOCK_COLOR_NAMES {
        assert!(!css.contains(&format!(".dot.{name}")), "{name}");
        for dark in [false, true] {
            let color = block_color_hex(name, dark);
            let rule = format!(".dot.{name} {{ background: {color}; }}");
            assert!(dot_stylesheet(dark).contains(&rule), "{rule}");
        }
    }
}

/// The dimmed style has too little contrast for text.
#[test]
fn only_decorative_icons_are_dimmed() {
    fn check(dir: &Path) {
        for path in std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
        {
            if path.is_dir() {
                check(&path);
            } else if !path.ends_with("tests.rs") {
                let code = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<_> = code.lines().collect();
                for i in 0..lines.len() {
                    if ["\"dimmed\"", "\"dim-label\""]
                        .iter()
                        .any(|class| lines[i].contains(class))
                    {
                        let before = lines[i.saturating_sub(8)..=i].join("\n");
                        let icon = before.contains("decorative_icon(") && !before.contains("Label");
                        assert!(icon, "{} {}", path.display(), i + 1);
                    }
                }
            }
        }
    }
    check(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
