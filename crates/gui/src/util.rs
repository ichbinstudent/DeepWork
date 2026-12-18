//! Small widget helpers.

use adw::prelude::*;
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::BlockStatus;
use deepwork_core::{describe_schedule, format_clock, format_time};
use gtk::gdk;

pub fn color_rgba_for_theme(name: &str, dark: bool) -> gdk::RGBA {
    let hex = crate::theme::block_color_hex(name, dark);
    gdk::RGBA::parse(hex).unwrap_or(gdk::RGBA::BLUE)
}

pub fn color_rgba(name: &str) -> gdk::RGBA {
    color_rgba_for_theme(name, adw::StyleManager::default().is_dark())
}

pub fn dot(color: &str) -> gtk::Box {
    let d = gtk::Box::builder()
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    d.add_css_class("dot");
    d.add_css_class(color);
    d
}

pub fn pill(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .build();
    l.add_css_class("pill-label");
    if !class.is_empty() {
        l.add_css_class(class);
    }
    l
}

/// Compact duration for tiles and the ring: "0m", "45m", "2h 05m".
pub fn short_duration(secs: f64) -> String {
    if secs < 60.0 {
        return "0m".into();
    }
    deepwork_core::format_duration(secs)
        .replace(" min", "m")
        .replace(" h ", "h ")
        .replace(" d ", "d ")
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

const ROW_KEY_PREFIX: &str = "dw-key:";
const CONTROL_NAME_PREFIX: &str = "dw-ctrl:";

/// Returns true if `widget` or any of its descendants currently holds root keyboard focus.
pub fn has_focus_within(widget: &impl IsA<gtk::Widget>) -> bool {
    let target = widget.upcast_ref::<gtk::Widget>();
    let Some(focused) = target.root().and_then(|r| r.focus()) else {
        return false;
    };
    focused == *target || focused.is_ancestor(target)
}

/// Tag a `gtk::ListBoxRow` with a stable key used to restore focus across rebuilds.
pub fn set_row_key(row: &impl IsA<gtk::ListBoxRow>, key: &str) {
    row.upcast_ref::<gtk::ListBoxRow>()
        .set_widget_name(&format!("{ROW_KEY_PREFIX}{key}"));
}

/// Tag an interactive descendant inside a `gtk::ListBoxRow` with a stable control name.
pub fn set_control_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    widget.set_widget_name(&format!("{CONTROL_NAME_PREFIX}{name}"));
}

fn row_key(row: &gtk::ListBoxRow) -> Option<String> {
    row.widget_name()
        .as_str()
        .strip_prefix(ROW_KEY_PREFIX)
        .map(str::to_string)
}

fn direct_row(list: &gtk::ListBox, widget: &gtk::Widget) -> Option<gtk::ListBoxRow> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let mut cur = widget.clone();
    loop {
        let parent = cur.parent()?;
        if parent == *list_widget {
            return cur.downcast::<gtk::ListBoxRow>().ok();
        }
        cur = parent;
    }
}

fn saved_control_name(row: &gtk::ListBoxRow, focused: &gtk::Widget) -> Option<String> {
    let row_widget = row.upcast_ref::<gtk::Widget>();
    let mut cur = focused.clone();
    while cur != *row_widget {
        if let Some(name) = cur.widget_name().as_str().strip_prefix(CONTROL_NAME_PREFIX) {
            return Some(name.to_string());
        }
        cur = cur.parent()?;
    }
    None
}

fn find_control(root: &gtk::Widget, ctrl_widget_name: &str) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(c) = child {
        if c.widget_name().as_str() == ctrl_widget_name {
            return Some(c);
        }
        if let Some(found) = find_control(&c, ctrl_widget_name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn focus_widget(w: &gtk::Widget) -> bool {
    w.is_visible() && w.is_sensitive() && w.grab_focus()
}

fn focus_control(row: &gtk::ListBoxRow, control_name: &str) -> bool {
    let target_name = format!("{CONTROL_NAME_PREFIX}{control_name}");
    find_control(row.upcast_ref(), &target_name).is_some_and(|w| focus_widget(&w))
}

fn focus_row_default(row: &gtk::ListBoxRow) -> bool {
    if !row.is_visible() || !row.is_sensitive() {
        return false;
    }
    if row.grab_focus() {
        return true;
    }
    row.child_focus(gtk::DirectionType::TabForward)
}

struct SavedListFocus {
    row_key: Option<String>,
    row_index: i32,
    control_name: Option<String>,
}

fn capture_list_focus(list: &gtk::ListBox) -> Option<SavedListFocus> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let focused = list_widget.root().and_then(|r| r.focus())?;
    if focused == *list_widget {
        return Some(SavedListFocus {
            row_key: None,
            row_index: 0,
            control_name: None,
        });
    }
    let row = direct_row(list, &focused)?;
    Some(SavedListFocus {
        row_key: row_key(&row),
        row_index: row.index(),
        control_name: saved_control_name(&row, &focused),
    })
}

fn restore_list_focus(list: &gtk::ListBox, saved: SavedListFocus, fallbacks: &[&gtk::Widget]) {
    let mut rows = Vec::new();
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        rows.push(row);
        i += 1;
    }

    if list.is_visible() && !rows.is_empty() {
        if let Some(key) = &saved.row_key
            && let Some(row) = rows
                .iter()
                .find(|r| row_key(r).as_deref() == Some(key.as_str()))
        {
            if let Some(ctrl) = &saved.control_name
                && focus_control(row, ctrl)
            {
                return;
            }
            if focus_row_default(row) {
                return;
            }
        }

        let n = rows.len();
        let start = saved.row_index.max(0).min((n - 1) as i32) as usize;
        let mut order = Vec::with_capacity(n);
        order.push(start);
        for d in 1..n {
            if start + d < n {
                order.push(start + d);
            }
            if start >= d {
                order.push(start - d);
            }
        }

        if let Some(ctrl) = &saved.control_name {
            for &idx in &order {
                if focus_control(&rows[idx], ctrl) {
                    return;
                }
            }
        }
        for &idx in &order {
            if focus_row_default(&rows[idx]) {
                return;
            }
        }
    }

    for fb in fallbacks {
        if focus_widget(fb) {
            return;
        }
    }
}

/// Rebuild a `gtk::ListBox` while preserving keyboard focus when it lies inside the list.
///
/// Before clearing rows, captures the focused row's stable key (or index) and any named
/// descendant control. After `build` appends new rows and updates visibility, restores focus
/// to the matching row/control, the closest surviving row, or the first focusable fallback.
pub fn rebuild_listbox(
    list: &gtk::ListBox,
    fallbacks: &[&gtk::Widget],
    build: impl FnOnce(&gtk::ListBox),
) {
    let saved = capture_list_focus(list);
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    build(list);
    if let Some(saved) = saved {
        restore_list_focus(list, saved, fallbacks);
    }
}

/// "22 websites · 4 apps" for a filter list.
pub fn list_summary(l: &deepwork_core::lists::FilterList) -> String {
    let mut parts = vec![];
    if !l.websites.is_empty() {
        parts.push(plural(l.websites.len(), "website", "websites"));
    }
    if !l.apps.is_empty() {
        parts.push(plural(l.apps.len(), "app", "apps"));
    }
    parts.join(" · ")
}

/// "all apps but 2" for a block that allows only some apps.
pub fn all_apps_but(allowed: usize) -> String {
    match allowed {
        0 => "all apps".into(),
        n => format!("all apps but {n}"),
    }
}

/// "2 lists · 46 websites · 22 apps · Weekdays 09:00–17:00 · Lock: Strict"
pub fn block_summary(cfg: &BlockConfig) -> String {
    let mut parts = vec![];
    if !cfg.lists.is_empty() {
        parts.push(plural(cfg.lists.len(), "list", "lists"));
    }
    let (sites, apps) = (cfg.effective_websites().len(), cfg.effective_apps().len());
    if sites > 0 {
        parts.push(plural(sites, "website", "websites"));
    }
    match cfg.allowed_apps() {
        Some(allowed) => parts.push(all_apps_but(allowed.len())),
        None if apps > 0 => parts.push(plural(apps, "app", "apps")),
        None => {}
    }
    if parts.is_empty() {
        parts.push("Empty".into());
    }
    if cfg.schedule_enabled && !cfg.schedule.is_empty() {
        parts.push(describe_schedule(&cfg.schedule));
    }
    if cfg.lock != LockKind::None {
        parts.push(format!("Lock: {}", cfg.lock.label()));
    }
    parts.join(" · ")
}

/// Decorative lock indicator paired with visible lock text in the row subtitle.
pub fn decorative_lock_icon(lock: LockKind) -> gtk::Image {
    let img = gtk::Image::builder()
        .icon_name("changes-prevent-symbolic")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .tooltip_text(format!("Lock: {}", lock.label()))
        .build();
    img.add_css_class("dim-label");
    img
}

/// One-line live state for an active block.
pub fn live_line(b: &BlockStatus, now: f64) -> String {
    if b.paused {
        return format!("On a break · back in {}", format_clock(b.pause_until - now));
    }
    if let Some((true, left)) = b.pomodoro {
        return format!("Pomodoro break · back in {}", format_clock(left));
    }
    let mut s = match b.window_end {
        Some(end) => format!(
            "{} left · until {}",
            format_clock(end - now),
            format_time(end)
        ),
        None => "Off".into(),
    };
    if let Some((false, left)) = b.pomodoro {
        s.push_str(&format!(" · break in {}", format_clock(left)));
    }
    s
}

/// Badge for a block: (text, css class).
pub fn badge(b: &BlockStatus) -> (&'static str, &'static str) {
    if b.on_break {
        ("Break", "break")
    } else if b.active && b.locked && b.config.lock == deepwork_core::model::LockKind::Hardcore {
        ("Hardcore", "locked")
    } else if b.active && b.locked {
        ("Locked", "locked")
    } else if b.active {
        ("Active", "active")
    } else if b.protected {
        ("Protected", "locked")
    } else if b.config.schedule_enabled && !b.config.schedule.is_empty() {
        ("Scheduled", "")
    } else {
        ("Off", "")
    }
}

pub fn set_accessible_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(name)]);
}

#[allow(dead_code)]
pub fn set_accessible_description(widget: &impl IsA<gtk::Widget>, description: &str) {
    widget
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Description(description)]);
}

pub fn set_labelled_by(widget: &impl IsA<gtk::Widget>, labels: &[&impl IsA<gtk::Widget>]) {
    let refs: Vec<&gtk::Accessible> = labels
        .iter()
        .map(|w| w.upcast_ref::<gtk::Widget>().upcast_ref())
        .collect();
    widget
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&refs)]);
}

pub fn set_described_by(widget: &impl IsA<gtk::Widget>, descriptions: &[&impl IsA<gtk::Widget>]) {
    let refs: Vec<&gtk::Accessible> = descriptions
        .iter()
        .map(|w| w.upcast_ref::<gtk::Widget>().upcast_ref())
        .collect();
    widget
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::DescribedBy(&refs)]);
}

pub fn decorative_icon(icon_name: &str) -> gtk::Image {
    gtk::Image::builder()
        .icon_name(icon_name)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

#[allow(dead_code)]
pub fn status_icon(icon_name: &str, label: &str) -> gtk::Image {
    let img = gtk::Image::builder()
        .icon_name(icon_name)
        .tooltip_text(label)
        .build();
    set_accessible_name(&img, label);
    img
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    icon_button_labeled(icon, tooltip, tooltip)
}

pub fn icon_button_labeled(icon: &str, tooltip: &str, accessible_name: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("flat");
    set_accessible_name(&b, accessible_name);
    b
}

pub fn text_button(label: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build();
    for c in classes {
        b.add_css_class(c);
    }
    b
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
        let widget = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .align(0.5)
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

/// Signature used to decide whether a list needs rebuilding.
pub fn signature<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Groups of the current user that give root-equivalent access (e.g.
/// `docker`), which hardcore mode can't take away.
pub fn root_equivalent_groups() -> Vec<String> {
    const RISKY: &[&str] = &["docker", "lxd", "incus-admin", "disk"];
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let Some(uid) = read("/proc/self/status").lines().find_map(|l| {
        l.strip_prefix("Uid:")
            .and_then(|v| v.split_whitespace().next().map(str::to_string))
    }) else {
        return vec![];
    };
    let passwd = read("/etc/passwd");
    let Some((name, gid)) = passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 3 && f[2] == uid).then(|| (f[0].to_string(), f[3].to_string()))
    }) else {
        return vec![];
    };
    read("/etc/group")
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() < 4 || !RISKY.contains(&f[0]) {
                return None;
            }
            let member = f[2] == gid || f[3].split(',').any(|m| m == name);
            member.then(|| f[0].to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn pump_events() {
        let ctx = gtk::glib::MainContext::default();
        while ctx.iteration(false) {}
    }

    fn make_site_row(site: &str) -> (adw::ActionRow, gtk::Button) {
        let row = adw::ActionRow::builder().title(site).build();
        set_row_key(&row, site);
        let rm = icon_button("user-trash-symbolic", "Remove");
        set_control_name(&rm, "remove");
        row.add_suffix(&rm);
        (row, rm)
    }

    /// Exercises GTK4/libadwaita focus preservation under a live display (e.g. Xvfb).
    /// Skips cleanly in headless environments without a display server.
    #[test]
    fn focus_preservation_and_transitions_gtk() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        if gtk::init().is_err() || adw::init().is_err() {
            return;
        }
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
        }

        let win = adw::Window::builder()
            .default_width(500)
            .default_height(400)
            .build();
        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let outside_btn = gtk::Button::with_label("Outside");
        let add_site = adw::EntryRow::builder().title("Add website").build();
        let entry_list = gtk::ListBox::new();
        entry_list.append(&add_site);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        root_box.append(&outside_btn);
        root_box.append(&entry_list);
        root_box.append(&list);
        win.set_content(Some(&root_box));
        win.present();
        pump_events();

        // 1. Focus stays on the same row key and control name across reorders/updates.
        let (r1, _rm1) = make_site_row("a.com");
        let (r2, rm2) = make_site_row("b.com");
        let (r3, _rm3) = make_site_row("c.com");
        list.append(&r1);
        list.append(&r2);
        list.append(&r3);
        pump_events();

        assert!(rm2.grab_focus());
        pump_events();
        assert!(has_focus_within(&list));
        assert!(!has_focus_within(&outside_btn));

        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            for site in ["c.com", "a.com", "b.com"] {
                let (row, _) = make_site_row(site);
                l.append(&row);
            }
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should remain set after reorder");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("b.com"));

        // 2. Deleting a middle row moves focus to the next row's remove button.
        let r_mid = list.row_at_index(1).unwrap();
        assert!(focus_control(&r_mid, "remove")); // "a.com" at index 1
        pump_events();

        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            for site in ["c.com", "b.com"] {
                let (row, _) = make_site_row(site);
                l.append(&row);
            }
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should move to next row");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("b.com"));

        // 3. Deleting the last row moves focus to the previous row's remove button.
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            let (row, _) = make_site_row("c.com");
            l.append(&row);
        });
        pump_events();

        let focused = RootExt::focus(&win).expect("focus should move to previous row");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("c.com"));

        // 4. Deleting the final remaining row falls back to add_site EntryRow.
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            l.set_visible(false);
        });
        pump_events();
        assert!(
            has_focus_within(&add_site),
            "focus should fall back to add_site when list becomes empty"
        );

        // 5. Rebuilding while focus is outside the list does NOT steal focus.
        assert!(outside_btn.grab_focus());
        pump_events();
        rebuild_listbox(&list, &[add_site.upcast_ref()], |l| {
            l.set_visible(true);
            let (row, _) = make_site_row("x.com");
            l.append(&row);
        });
        pump_events();
        assert!(
            has_focus_within(&outside_btn),
            "rebuild_listbox must not steal focus from outside"
        );

        // 6. Nested ExpanderRow focus is tracked by outer ExpanderRow key.
        rebuild_listbox(&list, &[outside_btn.upcast_ref()], |l| {
            for id in ["social", "news"] {
                let exp = adw::ExpanderRow::builder().title(id).build();
                set_row_key(&exp, id);
                let rm = icon_button("user-trash-symbolic", "Remove list");
                set_control_name(&rm, "remove");
                exp.add_suffix(&rm);
                let inner = adw::ActionRow::builder().title("Websites").build();
                exp.add_row(&inner);
                l.append(&exp);
            }
        });
        pump_events();
        let social_row = list.row_at_index(0).unwrap();
        assert!(focus_control(&social_row, "remove"));
        pump_events();
        rebuild_listbox(&list, &[outside_btn.upcast_ref()], |l| {
            let exp = adw::ExpanderRow::builder().title("news").build();
            set_row_key(&exp, "news");
            let rm = icon_button("user-trash-symbolic", "Remove list");
            set_control_name(&rm, "remove");
            exp.add_suffix(&rm);
            l.append(&exp);
        });
        pump_events();
        let focused = RootExt::focus(&win).expect("focus should survive expander deletion");
        assert_eq!(focused.widget_name().as_str(), "dw-ctrl:remove");
        let focused_row = direct_row(&list, &focused).expect("focus should stay in list");
        assert_eq!(row_key(&focused_row).as_deref(), Some("news"));

        // 7. AdwDialog with set_default_widget + set_focus focuses SpinRow and activates default once.
        let spin = adw::SpinRow::with_range(1.0, 60.0, 1.0);
        spin.set_title("Minutes");
        let go = gtk::Button::with_label("Start");
        let clicks = Rc::new(Cell::new(0u32));
        {
            let clicks = clicks.clone();
            go.connect_clicked(move |_| clicks.set(clicks.get() + 1));
        }
        fn bind_spin_activate(w: &gtk::Widget, btn: &gtk::Button) {
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Ok(t) = ch.clone().downcast::<gtk::Text>() {
                    let btn = btn.clone();
                    t.connect_activate(move |_| {
                        if btn.is_sensitive() {
                            btn.emit_clicked();
                        }
                    });
                } else {
                    bind_spin_activate(&ch, btn);
                }
                c = ch.next_sibling();
            }
        }
        bind_spin_activate(spin.upcast_ref(), &go);
        let dbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let dgroup = adw::PreferencesGroup::new();
        dgroup.add(&spin);
        dbox.append(&dgroup);
        dbox.append(&go);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&dbox));
        let dialog = adw::Dialog::builder().title("Test").child(&tv).build();
        dialog.set_default_widget(Some(&go));
        dialog.set_focus(Some(&spin));
        dialog.present(Some(&win));
        spin.grab_focus();
        pump_events();

        assert!(
            has_focus_within(&spin),
            "dialog should focus SpinRow instead of HeaderBar close button"
        );
        let focused = RootExt::focus(&win).expect("dialog should have focused widget");
        assert!(focused.is::<gtk::Text>());
        focused.emit_by_name::<()>("activate", &[]);
        pump_events();
        assert_eq!(
            clicks.get(),
            1,
            "pressing Enter in SpinRow should activate default button exactly once"
        );

        dialog.force_close();
        win.destroy();
    }

    #[test]
    fn block_summary_omits_lock_for_none() {
        let cfg = BlockConfig {
            websites: vec!["example.com".into()],
            lock: LockKind::None,
            ..Default::default()
        };
        let summary = block_summary(&cfg);
        assert_eq!(summary, "1 website");
        assert!(!summary.contains("Lock:"));
    }

    #[test]
    fn block_summary_includes_lock_label_for_all_locked_kinds() {
        for lock in LockKind::ALL {
            let cfg = BlockConfig {
                websites: vec!["example.com".into()],
                lock,
                ..Default::default()
            };
            let summary = block_summary(&cfg);
            if lock == LockKind::None {
                assert!(!summary.contains("Lock:"));
            } else {
                assert!(
                    summary.ends_with(&format!(" · Lock: {}", lock.label())),
                    "unexpected summary for {lock:?}: {summary}"
                );
            }
        }
    }

    #[test]
    fn block_summary_empty_locked_block_keeps_empty_and_lock() {
        let cfg = BlockConfig {
            lock: LockKind::Strict,
            ..Default::default()
        };
        assert_eq!(block_summary(&cfg), "Empty · Lock: Strict");
    }
}
