//! Small reusable GTK4 / libadwaita widget builders and color helpers.

use adw::prelude::*;
use deepwork_core::model::LockKind;
use gtk::builders::{BoxBuilder, LabelBuilder};
use gtk::pango::WrapMode;
use gtk::{AccessibleRole, Align, Orientation, PropagationPhase, gdk, glib};

/// Remove GTK's CSD shadow margin from a libadwaita window.
///
/// Libadwaita windows keep their real header bars in the content and use an
/// invisible titlebar placeholder. Disabling decorations hides only that
/// placeholder. It also removes the grips in the invisible margin, so the
/// window gets its own along the inside of its edges.
pub fn remove_window_shadow(window: &impl IsA<gtk::Window>) {
    window.set_decorated(false);
    super::resize_edges::add_resize_edges(window.upcast_ref());
}

pub fn color_rgba_for_theme(name: &str, dark: bool) -> gdk::RGBA {
    let hex = crate::theme::block_color_hex(name, dark);
    gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLUE)
}

pub fn color_rgba(name: &str) -> gdk::RGBA {
    color_rgba_for_theme(name, adw::StyleManager::default().is_dark())
}

/// Starts a box for widgets below each other.
pub fn vbox(spacing: i32) -> BoxBuilder {
    hbox(spacing).orientation(Orientation::Vertical)
}

/// Starts a box for widgets next to each other.
pub fn hbox(spacing: i32) -> BoxBuilder {
    gtk::Box::builder().spacing(spacing)
}

/// Starts a box whose widgets go to the next line when there's no more room.
pub fn wrap_box(spacing: i32, line_spacing: i32) -> adw::builders::WrapBoxBuilder {
    adw::WrapBox::builder()
        .child_spacing(spacing)
        .line_spacing(line_spacing)
}

/// Starts a label with its text at the start of the line, not in the middle.
pub fn start_label(text: impl Into<glib::GString>) -> LabelBuilder {
    gtk::Label::builder().label(text).xalign(0.0)
}

/// Like [`start_label`], and long text and words wrap.
pub fn wrap_label(text: impl Into<glib::GString>) -> LabelBuilder {
    start_label(text).wrap(true).wrap_mode(WrapMode::WordChar)
}

/// The space around a widget, for its builder.
pub trait Margins {
    fn margins(self, vertical: i32, horizontal: i32) -> Self;
}

macro_rules! margins {
    ($($builder:ty),+) => {$(
        impl Margins for $builder {
            fn margins(self, vertical: i32, horizontal: i32) -> Self {
                self.margin_top(vertical)
                    .margin_bottom(vertical)
                    .margin_start(horizontal)
                    .margin_end(horizontal)
            }
        }
    )+};
}
margins!(BoxBuilder, LabelBuilder, adw::builders::WrapBoxBuilder);

pub fn dot(color: &str) -> gtk::Box {
    let d = gtk::Box::builder()
        .valign(Align::Center)
        .halign(Align::Center)
        .build();
    d.add_css_class("dot");
    d.add_css_class(color);
    d
}

pub fn pill(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .valign(Align::Center)
        .build();
    l.add_css_class("pill-label");
    if !class.is_empty() {
        l.add_css_class(class);
    }
    l
}

/// Decorative lock indicator paired with visible lock text in the row subtitle.
pub fn decorative_lock_icon(lock: LockKind) -> gtk::Image {
    let img = decorative_icon("changes-prevent-symbolic");
    img.set_tooltip_text(Some(&format!("Lock: {}", lock.label())));
    img.add_css_class("dimmed");
    img
}

pub fn decorative_icon(icon_name: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon_name)
        .accessible_role(AccessibleRole::Presentation)
        .build()
}

pub fn decorative_image() -> gtk::Image {
    gtk::Image::builder()
        .accessible_role(AccessibleRole::Presentation)
        .build()
}

pub fn decorative_gicon(
    icon: Option<&gtk::gio::Icon>,
    fallback_icon_name: &str,
    pixel_size: i32,
) -> gtk::Image {
    let img = match icon {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name(fallback_icon_name),
    };
    img.set_pixel_size(pixel_size);
    img.set_accessible_role(AccessibleRole::Presentation);
    img
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    icon_button_labeled(icon, tooltip, tooltip)
}

pub fn icon_button_labeled(icon: &str, tooltip: &str, accessible_name: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(Align::Center)
        .build();
    b.add_css_class("flat");
    crate::a11y::set_label(&b, accessible_name);
    b
}

pub fn text_button(label: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .valign(Align::Center)
        .build();
    for c in classes {
        b.add_css_class(c);
    }
    b
}

/// A button with text that wraps, for narrow windows, at the start of its line.
pub fn wrapping_button(label: &str, classes: &[&str]) -> gtk::Button {
    let button = text_button(label, classes);
    if let Some(label) = button.child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_wrap_mode(WrapMode::WordChar);
        label.set_justify(gtk::Justification::Center);
    }
    button.set_halign(gtk::Align::Start);
    button
}

pub fn set_sensitive<const N: usize>(widgets: [&gtk::Widget; N], sensitive: bool) {
    for widget in widgets {
        widget.set_sensitive(sensitive);
    }
}

/// A list inside a frame, called `label` by screen readers, without selection.
pub fn boxed_list(label: &str) -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    crate::a11y::set_label(&list, label);
    list
}

pub fn text_button_labeled(label: &str, classes: &[&str], accessible_name: &str) -> gtk::Button {
    let b = text_button(label, classes);
    crate::a11y::set_label(&b, accessible_name);
    b
}

/// Build an `adw::ActionRow` with a single suffix action button linked via
/// `set_activatable_widget`.
///
/// The outer row is marked non-focusable so keyboard users land once on the
/// suffix button (avoiding duplicate Tab stops under WCAG 2.2 SC 2.4.3), while
/// pointer clicks anywhere on the row still activate the button.
pub fn action_button_row(
    title: &str,
    subtitle: &str,
    button_label: &str,
    button_classes: &[&str],
    accessible_name: &str,
) -> (adw::ActionRow, gtk::Button) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let button = text_button(button_label, button_classes);
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    crate::a11y::set_label(&button, accessible_name);
    row.set_focusable(false);
    (row, button)
}

/// A list row whose header (optional prefix + wrapping title/subtitle)
/// and trailing action controls live in `adw::WrapBox` containers so pills and
/// buttons wrap naturally onto additional lines at narrow widths or 200% text
/// scaling without crushing titles or forcing horizontal overflow.
#[derive(Clone)]
pub struct WrappingActionRow {
    pub row: gtk::ListBoxRow,
    header_box: gtk::Box,
    pub title: gtk::Label,
    pub subtitle: gtk::Label,
    pub actions: adw::WrapBox,
}

impl WrappingActionRow {
    pub fn new(title_text: &str, subtitle_text: Option<&str>, activatable: bool) -> Self {
        let title = gtk::Label::builder()
            .label(title_text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(WrapMode::WordChar)
            .css_classes(["title"])
            .build();
        let initial_sub = subtitle_text.unwrap_or("");
        let subtitle = gtk::Label::builder()
            .label(initial_sub)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(WrapMode::WordChar)
            .visible(!initial_sub.is_empty())
            .css_classes(["subtitle", "muted-text", "caption"])
            .build();
        let text_box = gtk::Box::builder()
            .orientation(Orientation::Vertical)
            .spacing(2)
            .valign(Align::Center)
            .hexpand(true)
            .build();
        text_box.append(&title);
        text_box.append(&subtitle);

        let header_box = gtk::Box::builder()
            .spacing(12)
            .valign(Align::Center)
            .hexpand(true)
            .build();
        header_box.append(&text_box);

        let actions = crate::util::wrap_box(6, 6)
            .align(1.0)
            .hexpand(true)
            .valign(Align::Center)
            .build();

        let outer = crate::util::wrap_box(12, 8)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        outer.append(&header_box);
        outer.append(&actions);

        // A preferences row, because `adw::PreferencesGroup` puts any other widget
        // below its list.
        let row = adw::PreferencesRow::builder()
            .activatable(activatable)
            .selectable(false)
            .focusable(activatable)
            .child(&outer)
            .build()
            .upcast::<gtk::ListBoxRow>();
        crate::a11y::set_labelled_by(&row, &[title.upcast_ref()]);
        crate::a11y::set_described_by(&row, &[subtitle.upcast_ref()]);

        Self {
            row,
            header_box,
            title,
            subtitle,
            actions,
        }
    }

    pub fn add_prefix(&self, widget: &impl IsA<gtk::Widget>) {
        self.header_box.prepend(widget);
    }

    pub fn add_action(&self, widget: &impl IsA<gtk::Widget>) {
        self.actions.append(widget);
    }
}

/// A size in pixels that fits normal text, for the text size of the system.
pub fn text_px(size: i32) -> i32 {
    let settings = gtk::Settings::default();
    adw::LengthUnit::Sp
        .to_px(f64::from(size), settings.as_ref())
        .round() as i32
}

/// Mutually-exclusive duration preset toggles that wrap cleanly on narrow widths.
#[derive(Clone)]
pub struct WrapToggleGroup {
    pub widget: adw::WrapBox,
    buttons: Vec<(u32, gtk::ToggleButton)>,
    syncing: std::rc::Rc<std::cell::Cell<bool>>,
}

impl WrapToggleGroup {
    pub fn new(choices: &[(u32, &str)]) -> Self {
        let widget = crate::util::wrap_box(6, 6)
            .align(0.5)
            .accessible_role(AccessibleRole::Group)
            .build();
        let mut buttons = Vec::with_capacity(choices.len());
        let mut first: Option<gtk::ToggleButton> = None;
        for &(val, label) in choices {
            let b = gtk::ToggleButton::builder().label(label).build();
            b.add_css_class("pill");
            if let Some(f) = &first {
                b.set_group(Some(f));
            } else {
                first = Some(b.clone());
            }
            widget.append(&b);
            buttons.push((val, b));
        }
        Self {
            widget,
            buttons,
            syncing: std::rc::Rc::new(std::cell::Cell::new(false)),
        }
    }

    pub fn set_active(&self, value: Option<u32>) {
        self.syncing.set(true);
        let mut matched = false;
        for (val, b) in &self.buttons {
            if value == Some(*val) {
                b.set_active(true);
                matched = true;
            }
        }
        if !matched {
            for (_, b) in &self.buttons {
                if b.is_active() {
                    b.set_active(false);
                }
            }
        }
        self.syncing.set(false);
    }

    pub fn connect_changed(&self, f: impl Fn(u32) + 'static) {
        let f = std::rc::Rc::new(f);
        for (val, b) in &self.buttons {
            let (val, f, syncing) = (*val, f.clone(), self.syncing.clone());
            b.connect_toggled(move |btn| {
                if !syncing.get() && btn.is_active() {
                    f(val);
                }
            });
        }
    }
}

/// Escape in `search` clears it, or calls `when_empty`. GTK's search entry keeps
/// the key to itself, so a dialog around it wouldn't close.
pub fn wire_search_escape(search: &gtk::SearchEntry, when_empty: impl Fn() + 'static) {
    search.connect_stop_search(move |search| {
        if search.text().is_empty() {
            when_empty();
        } else {
            search.set_text("");
        }
    });
}

/// Whether a scroll event moves up or down rather than sideways. Shift turns
/// the wheel sideways.
fn scrolls_vertically(event: &gdk::ScrollEvent) -> bool {
    let (dx, dy) = match event.direction() {
        gdk::ScrollDirection::Up | gdk::ScrollDirection::Down => (0.0, 1.0),
        gdk::ScrollDirection::Smooth => event.deltas(),
        _ => (1.0, 0.0),
    };
    dy.abs() > dx.abs()
        && !event
            .modifier_state()
            .contains(gdk::ModifierType::SHIFT_MASK)
}

fn scroll_controllers(widget: &gtk::Widget) -> Vec<gtk::EventControllerScroll> {
    widget
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(|c| c.ok()?.downcast().ok())
        .collect()
}

/// Let the page scroll while the pointer is over `input` (a time field or a
/// slider), instead of changing its value on the way past.
pub fn ignore_wheel(input: &impl IsA<gtk::Widget>) {
    for scroll in scroll_controllers(input.upcast_ref()) {
        scroll.set_propagation_phase(PropagationPhase::None);
    }
}

/// Let the page scroll while the pointer is over `scrolled`, which only scrolls
/// sideways. GTK would swallow the wheel there.
pub fn pass_on_vertical_scroll(scrolled: &gtk::ScrolledWindow) {
    let both = gtk::EventControllerScrollFlags::BOTH_AXES;
    let own = scroll_controllers(scrolled.upcast_ref());
    let watcher = gtk::EventControllerLegacy::new();
    watcher.set_propagation_phase(PropagationPhase::Capture);
    watcher.connect_event(move |_, event| {
        if let Some(event) = event.downcast_ref::<gdk::ScrollEvent>() {
            let vertical = scrolls_vertically(event);
            for scroll in &own {
                let flags = scroll.flags().difference(both);
                scroll.set_flags(if vertical { flags } else { flags | both });
            }
        }
        glib::Propagation::Proceed
    });
    scrolled.add_controller(watcher);
}

/// An `adw::SpinRow` for whole numbers that assistive technologies can see.
/// libadwaita gives it the role "presentation", which hides it with everything
/// in it; the role can only be set while it's created.
pub fn number_row(min: f64, max: f64, step: f64) -> adw::SpinRow {
    adw::SpinRow::builder()
        .accessible_role(AccessibleRole::ListItem)
        .adjustment(&gtk::Adjustment::new(min, min, max, step, step * 10.0, 0.0))
        .climb_rate(step)
        .digits(0)
        .numeric(true)
        .build()
}

/// A segmented switch between the modes of a form ("Duration", "Until"), set
/// apart from the pills that pick a value within a mode.
#[derive(Clone)]
pub struct ModeSwitch {
    pub widget: adw::ToggleGroup,
    modes: std::rc::Rc<[u32]>,
}

impl ModeSwitch {
    /// The first of `choices` starts out active.
    pub fn new(accessible_name: &str, choices: &[(u32, &str)]) -> Self {
        let widget = adw::ToggleGroup::builder()
            .halign(Align::Center)
            .css_classes(["round"])
            .build();
        crate::a11y::set_label(widget.upcast_ref::<gtk::Widget>(), accessible_name);
        for (_, label) in choices {
            widget.add(adw::Toggle::builder().label(*label).build());
        }
        widget.set_active(0);
        Self {
            widget,
            modes: choices.iter().map(|(mode, _)| *mode).collect(),
        }
    }

    pub fn connect_changed(&self, f: impl Fn(u32) + 'static) {
        self.widget
            .connect_active_notify(with!([modes = self.modes], move |group| {
                if let Some(mode) = modes.get(group.active() as usize) {
                    f(*mode);
                }
            }));
    }
}

#[cfg(test)]
mod tests;
