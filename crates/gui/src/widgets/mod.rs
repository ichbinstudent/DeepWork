pub mod a11y;
pub mod chart;
pub mod ring;
pub mod schedule;

use gtk::prelude::*;
use gtk::{cairo, gdk, pango};

/// Set the Cairo source color using a normalized target alpha rather than
/// multiplying by `c.alpha()`. This keeps contrast consistent across Adwaita
/// Light (where foreground alpha is 0.80) and Adwaita Dark (1.00).
pub fn set_source_alpha(cr: &cairo::Context, c: &gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(
        c.red() as f64,
        c.green() as f64,
        c.blue() as f64,
        alpha.clamp(0.0, 1.0),
    );
}

pub fn set_source_opaque(cr: &cairo::Context, c: &gdk::RGBA) {
    set_source_alpha(cr, c, 1.0);
}

pub fn is_dark() -> bool {
    adw::StyleManager::default().is_dark()
}

/// Queue a redraw on `widget` whenever Adwaita switches between Light and Dark
/// or changes the system accent color.
pub fn connect_theme_redraw(widget: &impl IsA<gtk::Widget>) {
    let style = adw::StyleManager::default();
    let w_dark = widget.downgrade();
    let dark_id = style.connect_dark_notify(move |_| {
        if let Some(w) = w_dark.upgrade() {
            w.queue_draw();
        }
    });
    let w_accent = widget.downgrade();
    let accent_id = style.connect_accent_color_notify(move |_| {
        if let Some(w) = w_accent.upgrade() {
            w.queue_draw();
        }
    });
    let ids = std::cell::RefCell::new(Some((dark_id, accent_id)));
    widget.connect_destroy(move |_| {
        if let Some((dark_id, accent_id)) = ids.borrow_mut().take() {
            let style = adw::StyleManager::default();
            style.disconnect(dark_id);
            style.disconnect(accent_id);
        }
    });
}

pub fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

/// Build a Pango layout using the widget's Pango context font scaled by `scale`.
fn scaled_layout(widget: &impl IsA<gtk::Widget>, s: &str, scale: f64, bold: bool) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(s));
    let mut fd = layout.context().font_description().unwrap_or_default();
    let base = if fd.size() > 0 {
        fd.size() as f64
    } else {
        11.0 * pango::SCALE as f64
    };
    let size = (base * scale).round().max(1.0) as i32;
    if fd.is_size_absolute() {
        fd.set_absolute_size(size as f64);
    } else {
        fd.set_size(size);
    }
    if bold {
        fd.set_weight(pango::Weight::Bold);
    }
    layout.set_font_description(Some(&fd));
    layout
}

/// Measure pixel extents `(width, height)` of `s` using the widget's font
/// scaled by `scale`.
pub fn measure_text(widget: &impl IsA<gtk::Widget>, s: &str, scale: f64, bold: bool) -> (f64, f64) {
    let (w, h) = scaled_layout(widget, s, scale, bold).pixel_size();
    (w as f64, h as f64)
}

/// Draw text with the widget's font scaled by `scale`. `align`: 0 = left,
/// 0.5 = centre, 1 = right relative to `x`; `y` is the top edge.
#[allow(clippy::too_many_arguments)]
pub fn text(
    widget: &impl IsA<gtk::Widget>,
    cr: &cairo::Context,
    s: &str,
    x: f64,
    y: f64,
    align: f64,
    scale: f64,
    bold: bool,
) -> (f64, f64) {
    let layout = scaled_layout(widget, s, scale, bold);
    let (w, h) = layout.pixel_size();
    cr.move_to(x - w as f64 * align, y);
    pangocairo::functions::show_layout(cr, &layout);
    (w as f64, h as f64)
}

/// Invoke `f` whenever the widget is realized or system font / DPI settings change,
/// automatically disconnecting the settings handlers when `widget` is destroyed.
pub fn on_font_change(widget: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let f = std::rc::Rc::new(f);
    {
        let f = f.clone();
        widget.connect_realize(move |_| f());
    }
    if let Some(settings) = gtk::Settings::default() {
        let f1 = f.clone();
        let h1 = settings.connect_notify_local(Some("gtk-xft-dpi"), move |_, _| f1());
        let f2 = f.clone();
        let h2 = settings.connect_notify_local(Some("gtk-font-name"), move |_, _| f2());
        let ids = std::rc::Rc::new(std::cell::RefCell::new(Some((h1, h2))));
        widget.connect_destroy(move |_| {
            if let Some((h1, h2)) = ids.borrow_mut().take() {
                settings.disconnect(h1);
                settings.disconnect(h2);
            }
        });
    }
}

pub fn accent() -> gdk::RGBA {
    adw::StyleManager::default().accent_color_rgba()
}
