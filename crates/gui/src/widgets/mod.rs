pub mod chart;
pub mod hooks;
pub mod ring;
pub mod schedule;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::{AdwApplicationWindowExt, AdwWindowExt};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};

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

/// Clamp a callout rectangle of size `(box_w, box_h)` centered horizontally on
/// `anchor_x` and placed at `preferred_y` (or `fallback_y` if `preferred_y`
/// would clip `min_y`) strictly inside `[min_x, max_x]` × `[min_y, max_y]`.
#[allow(clippy::too_many_arguments)]
pub fn clamp_callout_rect(
    anchor_x: f64,
    preferred_y: f64,
    fallback_y: f64,
    box_w: f64,
    box_h: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
) -> (f64, f64) {
    let max_left = (max_x - box_w).max(min_x);
    let x = (anchor_x - box_w / 2.0).clamp(min_x, max_left);
    let max_top = (max_y - box_h).max(min_y);
    let y = if preferred_y >= min_y {
        preferred_y.clamp(min_y, max_top)
    } else {
        fallback_y.clamp(min_y, max_top)
    };
    (x, y)
}

/// Draw a theme-aware, high-contrast rounded callout box containing `label` at `(x, y)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_callout(
    widget: &impl IsA<gtk::Widget>,
    cr: &cairo::Context,
    fg: &gdk::RGBA,
    label: &str,
    x: f64,
    y: f64,
    box_w: f64,
    box_h: f64,
    pad_x: f64,
    pad_y: f64,
    scale: f64,
) {
    if is_dark() {
        cr.set_source_rgba(0.14, 0.14, 0.16, 0.96);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    }
    rounded_rect(cr, x, y, box_w, box_h, 6.0);
    let _ = cr.fill();

    set_source_alpha(cr, fg, crate::theme::CELL_BORDER_ALPHA);
    cr.set_line_width(1.0);
    rounded_rect(
        cr,
        x + 0.5,
        y + 0.5,
        (box_w - 1.0).max(1.0),
        (box_h - 1.0).max(1.0),
        5.5,
    );
    let _ = cr.stroke();

    set_source_alpha(cr, fg, crate::theme::CAIRO_LABEL_HIGHLIGHT_ALPHA);
    text(widget, cr, label, x + pad_x, y + pad_y, 0.0, scale, true);
}

/// Axis-aligned rectangle in widget coordinates for callout hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalloutRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl CalloutRect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn contains(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

/// Compute a narrow pointer-retention bridge corridor strictly spanning the
/// vertical gap between a trigger item and its callout pill.
///
/// Returns `None` when the callout already overlaps or touches the trigger
/// vertically.
pub fn bridge_corridor(trigger: CalloutRect, callout: CalloutRect) -> Option<CalloutRect> {
    let (gap_y, gap_h) = if callout.bottom() < trigger.y {
        (callout.bottom(), trigger.y - callout.bottom())
    } else if callout.y > trigger.bottom() {
        (trigger.bottom(), callout.y - trigger.bottom())
    } else {
        return None;
    };

    let overlap_l = trigger.x.max(callout.x);
    let overlap_r = trigger.right().min(callout.right());
    let (x0, x1) = if overlap_l <= overlap_r {
        // Keep the corridor narrow around the trigger while allowing slight
        // diagonal pointer movement across the gap, clamped to the callout box.
        (
            (overlap_l - 4.0).max(callout.x),
            (overlap_r + 4.0).min(callout.right()),
        )
    } else {
        (
            trigger.right().min(callout.right()),
            trigger.x.max(callout.x),
        )
    };
    Some(CalloutRect::new(x0, gap_y, (x1 - x0).max(0.0), gap_h))
}

/// Shared WCAG 2.2 SC 1.4.13 hover/focus callout state controller.
///
/// Tracks the currently rendered callout box and its bridge corridor so the
/// pointer can move onto the callout without hiding or switching it, and
/// tracks explicit Escape dismissal per target until the target changes or
/// hover/focus leaves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalloutState<T: Copy + PartialEq> {
    active: Option<T>,
    rect: Option<CalloutRect>,
    bridge: Option<CalloutRect>,
    dismissed_for: Option<T>,
}

impl<T: Copy + PartialEq> Default for CalloutState<T> {
    fn default() -> Self {
        Self {
            active: None,
            rect: None,
            bridge: None,
            dismissed_for: None,
        }
    }
}

impl<T: Copy + PartialEq> CalloutState<T> {
    pub fn is_visible(&self) -> bool {
        self.active.is_some()
    }

    #[cfg(test)]
    pub fn active(&self) -> Option<T> {
        self.active
    }

    pub fn should_show(&self, target: T) -> bool {
        self.dismissed_for != Some(target)
    }

    pub fn set_visible(&mut self, target: T, rect: CalloutRect, trigger: CalloutRect) {
        self.active = Some(target);
        self.rect = Some(rect);
        self.bridge = bridge_corridor(trigger, rect);
    }

    /// Clear rendered callout geometry while preserving `dismissed_for`.
    pub fn clear_visible(&mut self) {
        self.active = None;
        self.rect = None;
        self.bridge = None;
    }

    /// Returns `true` when `(x, y)` lies inside the visible callout pill or
    /// its bridge corridor.
    pub fn contains_pointer(&self, x: f64, y: f64) -> bool {
        if !self.is_visible() {
            return false;
        }
        self.rect.is_some_and(|r| r.contains(x, y)) || self.bridge.is_some_and(|b| b.contains(x, y))
    }

    /// Dismiss the currently visible callout via Escape.
    ///
    /// Returns `true` if a callout was visible and dismissed (caller should
    /// stop Escape propagation and redraw), or `false` if no callout was
    /// visible.
    pub fn dismiss(&mut self) -> bool {
        let Some(target) = self.active.take() else {
            return false;
        };
        self.rect = None;
        self.bridge = None;
        self.dismissed_for = Some(target);
        true
    }

    /// Notify the controller that the active hover or focus target changed.
    /// Resets `dismissed_for` and clears stale geometry.
    pub fn on_target_changed(&mut self, next: Option<T>) {
        if self.dismissed_for != next {
            self.dismissed_for = None;
        }
        self.clear_visible();
    }

    pub fn reset_dismissed(&mut self) {
        self.dismissed_for = None;
    }

    pub fn clear(&mut self) {
        self.active = None;
        self.rect = None;
        self.bridge = None;
        self.dismissed_for = None;
    }
}

/// Returns `true` for an unmodified Escape press (ignoring lock modifiers).
pub fn is_unmodified_escape(key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let disallowed = gdk::ModifierType::SHIFT_MASK
        | gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK;
    key == gdk::Key::Escape && !mods.intersects(disallowed)
}

/// Attach a Capture-phase Escape handler on `widget`'s root window so hovered
/// callouts can be dismissed even when `widget` does not hold keyboard focus.
///
/// Only consumes Escape when `widget` is mapped and visible, no Adwaita dialog
/// or popover menu is active, and `callout` is currently visible.
pub fn connect_escape_dismiss<T: Copy + PartialEq + 'static>(
    widget: &impl IsA<gtk::Widget>,
    callout: Rc<RefCell<CalloutState<T>>>,
) {
    type AttachedKeyController = Option<(glib::WeakRef<gtk::Widget>, gtk::EventControllerKey)>;
    let attached: Rc<RefCell<AttachedKeyController>> = Rc::default();

    let detach = {
        let attached = attached.clone();
        move || {
            if let Some((root_weak, ctrl)) = attached.borrow_mut().take()
                && let Some(root) = root_weak.upgrade()
            {
                root.remove_controller(&ctrl);
            }
        }
    };

    let attach = {
        let attached = attached.clone();
        let detach = detach.clone();
        let callout = callout.clone();
        move |w: &gtk::Widget| {
            detach();
            let Some(root) = w.root() else {
                return;
            };
            let root_widget: gtk::Widget = root.upcast();
            let ctrl = gtk::EventControllerKey::new();
            ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
            let w_weak = w.downgrade();
            let callout = callout.clone();
            ctrl.connect_key_pressed(move |_, key, _, mods| {
                if !is_unmodified_escape(key, mods) {
                    return glib::Propagation::Proceed;
                }
                let Some(w) = w_weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if !w.is_mapped() || !w.is_visible() {
                    return glib::Propagation::Proceed;
                }
                if let Some(root) = w.root() {
                    if let Some(win) = root.downcast_ref::<adw::ApplicationWindow>()
                        && win.visible_dialog().is_some()
                    {
                        return glib::Propagation::Proceed;
                    }
                    if let Some(win) = root.downcast_ref::<adw::Window>()
                        && win.visible_dialog().is_some()
                    {
                        return glib::Propagation::Proceed;
                    }
                    if let Some(win) = root.downcast_ref::<gtk::Window>()
                        && let Some(focus) = gtk::prelude::GtkWindowExt::focus(win)
                        && focus.ancestor(gtk::Popover::static_type()).is_some()
                    {
                        return glib::Propagation::Proceed;
                    }
                }
                if callout.borrow_mut().dismiss() {
                    w.queue_draw();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            root_widget.add_controller(ctrl.clone());
            *attached.borrow_mut() = Some((root_widget.downgrade(), ctrl));
        }
    };

    {
        let attach = attach.clone();
        widget.connect_root_notify(move |w| attach(w.upcast_ref()));
    }
    widget.connect_destroy(move |_| detach());
    attach(widget.upcast_ref());
}

#[cfg(test)]
mod tests;
