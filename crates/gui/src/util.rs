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

pub fn clear_listbox(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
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
