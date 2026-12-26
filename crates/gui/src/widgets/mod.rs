//! Widgets that draw themselves, and what they share.

pub mod chart;
pub mod hooks;
pub mod owl;
pub mod ring;
pub mod schedule;

use std::cell::RefCell;
use std::f64::consts::PI;

use adw::prelude::*;
use gtk::{cairo, gdk, glib, pango};

use crate::theme::{
    CAIRO_LABEL_HIGHLIGHT_ALPHA, CELL_BORDER_ALPHA, FOCUS_RING_ALPHA, FOCUS_RING_WIDTH,
};

/// The size relative to the font of the widget, and whether it's bold.
pub type Font = (f64, bool);

const CALLOUT_FONT: Font = (8.0 / 11.0, true);
const CALLOUT_PADDING: (f64, f64) = (8.0, 4.0);

/// Calls `f` when `property` of `object` changes, for as long as `widget` exists.
fn while_alive(
    widget: &impl IsA<gtk::Widget>,
    object: &impl IsA<glib::Object>,
    property: &str,
    f: impl Fn(&gtk::Widget) + 'static,
) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let changed = glib::closure_local!(
        #[watch]
        widget,
        move |_: glib::Object, _: glib::ParamSpec| f(widget)
    );
    object.connect_closure(&format!("notify::{property}"), false, changed);
}

/// Draws `widget` again when the theme or the accent color of the system changes.
pub fn connect_theme_redraw(widget: &impl IsA<gtk::Widget>) {
    let style = adw::StyleManager::default();
    for property in ["dark", "accent-color"] {
        while_alive(widget, &style, property, |widget| widget.queue_draw());
    }
}

/// Calls `f` when `widget` gets its fonts and when they change.
pub fn on_font_change(widget: &impl IsA<gtk::Widget>, f: impl Fn() + Clone + 'static) {
    let settings = widget.settings();
    for property in ["gtk-xft-dpi", "gtk-font-name"] {
        while_alive(widget, &settings, property, with!([f], move |_| f()));
    }
    widget.connect_realize(move |_| f());
}

pub fn accent() -> gdk::RGBA {
    adw::StyleManager::default().accent_color_rgba()
}

fn is_dark() -> bool {
    adw::StyleManager::default().is_dark()
}

fn layout(widget: &impl IsA<gtk::Widget>, text: &str, (scale, bold): Font) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(text));
    let mut font = layout.context().font_description().unwrap_or_default();
    let normal = if font.size() > 0 {
        font.size()
    } else {
        11 * pango::SCALE
    };
    let size = (normal as f64 * scale).round().max(1.0);
    if font.is_size_absolute() {
        font.set_absolute_size(size);
    } else {
        font.set_size(size as i32);
    }
    if bold {
        font.set_weight(pango::Weight::Bold);
    }
    layout.set_font_description(Some(&font));
    layout
}

/// The largest width and height of these texts in pixels.
pub fn text_size<S: AsRef<str>>(
    widget: &impl IsA<gtk::Widget>,
    texts: impl IntoIterator<Item = (S, Font)>,
) -> (f64, f64) {
    texts
        .into_iter()
        .fold((0.0, 0.0), |(max_w, max_h): (f64, f64), (text, font)| {
            let (w, h) = layout(widget, text.as_ref(), font).pixel_size();
            (max_w.max(w.into()), max_h.max(h.into()))
        })
}

/// A rectangle within a widget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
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

    pub fn contains(self, x: f64, y: f64) -> bool {
        (self.x..=self.right()).contains(&x) && (self.y..=self.bottom()).contains(&y)
    }

    /// Smaller by `by` on every side.
    pub fn inset(self, by: f64) -> Self {
        Self::new(
            self.x + by,
            self.y + by,
            self.w - 2.0 * by,
            self.h - 2.0 * by,
        )
    }
}

/// Where a widget draws itself.
pub struct Canvas<'a> {
    pub area: &'a gtk::DrawingArea,
    pub cr: &'a cairo::Context,
    pub w: f64,
    pub h: f64,
}

/// Lets `draw` draw the widget.
pub fn set_draw(area: &gtk::DrawingArea, draw: impl Fn(&Canvas) + 'static) {
    area.set_draw_func(move |area, cr, w, h| {
        draw(&Canvas {
            area,
            cr,
            w: w.into(),
            h: h.into(),
        });
    });
}

impl Canvas<'_> {
    pub fn color(&self, color: &gdk::RGBA) {
        self.cr.set_source_rgb(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
        );
    }

    /// Draws in the color of the text with this opacity. The color's own opacity
    /// is ignored, because it differs between the light and the dark theme.
    pub fn ink(&self, alpha: f64) {
        let c = self.area.color();
        self.cr
            .set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), alpha);
    }

    pub fn path(&self, Rect { x, y, w, h }: Rect, radius: f64) {
        let r = radius.min(w / 2.0).min(h / 2.0);
        self.cr.new_sub_path();
        for (x, y, quarter) in [
            (x + w - r, y + r, -1.0),
            (x + w - r, y + h - r, 0.0),
            (x + r, y + h - r, 1.0),
            (x + r, y + r, 2.0),
        ] {
            self.cr
                .arc(x, y, r, quarter * PI / 2.0, (quarter + 1.0) * PI / 2.0);
        }
        self.cr.close_path();
    }

    pub fn fill(&self, rect: Rect, radius: f64) {
        self.path(rect, radius);
        let _ = self.cr.fill();
    }

    pub fn outline(&self, rect: Rect, radius: f64, width: f64) {
        self.cr.set_line_width(width);
        self.path(rect, radius);
        let _ = self.cr.stroke();
    }

    pub fn line(&self, from: (f64, f64), to: (f64, f64), width: f64) {
        self.cr.set_line_width(width);
        self.cr.move_to(from.0, from.1);
        self.cr.line_to(to.0, to.1);
        let _ = self.cr.stroke();
    }

    /// Runs `draw` with dashed lines.
    pub fn dashed(&self, dashes: [f64; 2], draw: impl FnOnce()) {
        self.cr.set_dash(&dashes, 0.0);
        draw();
        self.cr.set_dash(&[], 0.0);
    }

    /// Runs `draw`, which draws only within `rect`.
    pub fn clipped(&self, rect: Rect, radius: f64, draw: impl FnOnce()) {
        let _ = self.cr.save();
        self.path(rect, radius);
        self.cr.clip();
        draw();
        let _ = self.cr.restore();
    }

    /// Draws `text` below `y`. `align` is the part of it that is left of `x`.
    pub fn text(&self, text: &str, (x, y): (f64, f64), align: f64, font: Font) {
        let layout = layout(self.area, text, font);
        self.cr.move_to(x - layout.pixel_size().0 as f64 * align, y);
        pangocairo::functions::show_layout(self.cr, &layout);
    }

    pub fn focus_ring(&self, rect: Rect, radius: f64) {
        self.ink(FOCUS_RING_ALPHA);
        self.outline(rect, radius, FOCUS_RING_WIDTH);
    }

    /// Draws a callout about `trigger`, unless it was dismissed: above it if
    /// there is room, else at `other_y`, and always `within` a part of the widget.
    pub fn callout<T: Copy + PartialEq>(
        &self,
        state: &RefCell<CalloutState<T>>,
        (target, label): (T, &str),
        trigger: Rect,
        other_y: f64,
        within: Rect,
    ) {
        let mut state = state.borrow_mut();
        if !state.should_show(target) {
            return;
        }
        let (w, h) = text_size(self.area, [(label, CALLOUT_FONT)]);
        let (pad_x, pad_y) = CALLOUT_PADDING;
        let size = (w + 2.0 * pad_x, h + 2.0 * pad_y);
        let callout = place_callout(size, trigger, other_y, within);
        state.set_visible(target, callout, trigger);
        let (r, g, b) = if is_dark() {
            (0.14, 0.14, 0.16)
        } else {
            (1.0, 1.0, 1.0)
        };
        self.cr.set_source_rgba(r, g, b, 0.96);
        self.fill(callout, 6.0);
        self.ink(CELL_BORDER_ALPHA);
        self.outline(callout.inset(0.5), 5.5, 1.0);
        self.ink(CAIRO_LABEL_HIGHLIGHT_ALPHA);
        self.text(
            label,
            (callout.x + pad_x, callout.y + pad_y),
            0.0,
            CALLOUT_FONT,
        );
    }
}

fn place_callout((w, h): (f64, f64), trigger: Rect, other_y: f64, within: Rect) -> Rect {
    let x = trigger.x + (trigger.w - w) / 2.0;
    let above = trigger.y - h - 6.0;
    let y = if above >= within.y { above } else { other_y };
    let x = x.min(within.right() - w).max(within.x);
    Rect::new(x, y.min(within.bottom() - h).max(within.y), w, h)
}

/// The gap between an item and its callout, which the pointer may cross. It's
/// little wider than the item, so that its neighbors stay reachable.
fn bridge(trigger: Rect, callout: Rect) -> Option<Rect> {
    let (top, bottom) = if callout.bottom() < trigger.y {
        (callout.bottom(), trigger.y)
    } else if callout.y > trigger.bottom() {
        (trigger.bottom(), callout.y)
    } else {
        return None;
    };
    let left = trigger.x.max(callout.x);
    let right = trigger.right().min(callout.right());
    let (left, right) = if left <= right {
        (
            (left - 4.0).max(callout.x),
            (right + 4.0).min(callout.right()),
        )
    } else {
        (right, left)
    };
    Some(Rect::new(left, top, right - left, bottom - top))
}

/// The callout for what the pointer or the keyboard focus is on (WCAG 2.2,
/// 1.4.13): the pointer can move onto it, and Escape hides it until there is
/// another target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalloutState<T> {
    visible: Option<(T, Rect, Option<Rect>)>,
    dismissed: Option<T>,
}

impl<T> Default for CalloutState<T> {
    fn default() -> Self {
        Self {
            visible: None,
            dismissed: None,
        }
    }
}

impl<T: Copy + PartialEq> CalloutState<T> {
    pub fn should_show(&self, target: T) -> bool {
        self.dismissed != Some(target)
    }

    pub fn set_visible(&mut self, target: T, callout: Rect, trigger: Rect) {
        self.visible = Some((target, callout, bridge(trigger, callout)));
    }

    /// Whether the pointer is on the callout or on the way to it.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.visible.is_some_and(|(_, callout, bridge)| {
            callout.contains(x, y) || bridge.is_some_and(|b| b.contains(x, y))
        })
    }

    /// Hides the callout. Returns whether there was one.
    pub fn dismiss(&mut self) -> bool {
        let Some((target, ..)) = self.visible.take() else {
            return false;
        };
        self.dismissed = Some(target);
        true
    }

    /// Hides the callout until it's drawn for the new target.
    pub fn change_to(&mut self, target: Option<T>) {
        self.visible = None;
        self.dismissed = self.dismissed.filter(|_| self.dismissed == target);
    }
}

/// Lets Escape hide a callout of `widget`, also while the keyboard focus is
/// elsewhere in the window. `dismiss` returns whether there was one; otherwise
/// the key does what it usually does.
pub fn connect_escape_dismiss(
    widget: &impl IsA<gtk::Widget>,
    dismiss: impl Fn() -> bool + 'static,
) {
    let action = gtk::CallbackAction::new(move |widget, _| {
        let window = widget.root().and_downcast::<adw::ApplicationWindow>();
        let is_covered = window.is_some_and(|window| {
            let focus = GtkWindowExt::focus(&window);
            window.visible_dialog().is_some()
                || focus.is_some_and(|w| w.ancestor(gtk::Popover::static_type()).is_some())
        });
        if is_covered || !widget.is_mapped() || !dismiss() {
            return glib::Propagation::Proceed;
        }
        widget.queue_draw();
        glib::Propagation::Stop
    });
    let escape = gtk::KeyvalTrigger::new(gdk::Key::Escape, gdk::ModifierType::empty());
    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Global);
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.add_shortcut(gtk::Shortcut::new(Some(escape), Some(action)));
    widget.add_controller(keys);
}

#[cfg(test)]
mod tests;
