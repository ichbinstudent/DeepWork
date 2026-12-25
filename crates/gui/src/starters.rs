//! Curated one-click starter block templates for empty Focus and Blocks pages.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::lists::TargetOs;
use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::protocol::Capabilities;

use crate::a11y;
use crate::editor;
use crate::util::{AsyncFocusGuard, dot, plural, text_button};
use crate::window::Ctx;

/// A curated starter block backed by built-in filter list IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StarterTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub color: &'static str,
    pub lists: &'static [&'static str],
}

/// Curated starter templates offered on empty Focus and Blocks pages.
pub const STARTERS: &[StarterTemplate] = &[
    StarterTemplate {
        id: "distractions",
        name: "Distractions",
        description: "Block social feeds, streaming video, news, and wiki rabbit holes.",
        color: "blue",
        lists: &["social", "video", "news", "rabbitholes"],
    },
    StarterTemplate {
        id: "social_chat",
        name: "Social and Chat",
        description: "Silence social networks and messaging apps while you work.",
        color: "purple",
        lists: &["social", "chat"],
    },
    StarterTemplate {
        id: "deep_focus",
        name: "Deep Focus",
        description: "Shut out feeds, chat, videos, games, and online shopping.",
        color: "teal",
        lists: &["social", "chat", "video", "games", "shopping"],
    },
    StarterTemplate {
        id: "offline_writing",
        name: "Offline Writing",
        description: "Close all web browsers for distraction-free offline work.",
        color: "orange",
        lists: &["browsers"],
    },
];

impl StarterTemplate {
    /// Build a `BlockConfig` referencing the template's built-in filter lists
    /// with `LockKind::None` so new users never lock themselves out by mistake.
    pub fn to_block_config(self) -> BlockConfig {
        BlockConfig {
            name: self.name.into(),
            color: self.color.into(),
            lists: self.lists.iter().map(|id| (*id).to_string()).collect(),
            lock: LockKind::None,
            ..BlockConfig::default()
        }
    }

    /// Count effective websites and apps supported on the current platform.
    pub fn supported_counts(&self, caps: &Capabilities) -> (usize, usize) {
        let cfg = self.to_block_config();
        let sites = if caps.websites {
            cfg.effective_websites().len()
        } else {
            0
        };
        let apps = if caps.apps {
            cfg.counted_apps(TargetOs::current()).len()
        } else {
            0
        };
        (sites, apps)
    }

    /// Returns true if this template blocks at least one website or app on the
    /// current platform.
    pub fn is_supported(&self, caps: &Capabilities) -> bool {
        let (sites, apps) = self.supported_counts(caps);
        sites > 0 || apps > 0
    }

    /// Capability-aware summary of included websites and apps, e.g.
    /// `"54 websites · 12 apps"`.
    pub fn summary(&self, caps: &Capabilities) -> String {
        let (sites, apps) = self.supported_counts(caps);
        let mut parts = Vec::with_capacity(2);
        if sites > 0 {
            parts.push(plural(sites, "website", "websites"));
        }
        if apps > 0 {
            parts.push(plural(apps, "app", "apps"));
        }
        parts.join(" · ")
    }
}

/// Return the starter templates supported on the current platform.
pub fn available_templates(caps: &Capabilities) -> Vec<&'static StarterTemplate> {
    STARTERS.iter().filter(|t| t.is_supported(caps)).collect()
}

fn starter_card(
    ctx: &Rc<Ctx>,
    template: &'static StarterTemplate,
    caps: &Capabilities,
    fallbacks: &Rc<RefCell<Vec<gtk::Widget>>>,
) -> gtk::Box {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .build();
    card.add_css_class("starter-card");

    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .valign(gtk::Align::Center)
        .build();
    header.append(&dot(template.color));

    let title = gtk::Label::builder()
        .label(template.name)
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .css_classes(["heading"])
        .build();
    header.append(&title);
    card.append(&header);

    a11y::label_container(&card, gtk::AccessibleRole::Group, &title);

    let desc = gtk::Label::builder()
        .label(template.description)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(36)
        .css_classes(["muted-text"])
        .build();
    card.append(&desc);

    let summary = gtk::Label::builder()
        .label(template.summary(caps))
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(36)
        .vexpand(true)
        .valign(gtk::Align::Start)
        .css_classes(["caption", "muted-text"])
        .build();
    card.append(&summary);

    let actions = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(6)
        .margin_top(6)
        .build();

    let add_btn = text_button("Add", &["suggested-action"]);
    add_btn.set_tooltip_text(Some(&format!("Create {} block", template.name)));
    a11y::set_label(&add_btn, &format!("Add {} block", template.name));
    {
        let ctx = ctx.clone();
        let fallbacks = fallbacks.clone();
        add_btn.connect_clicked(move |btn| {
            let focus_guard = AsyncFocusGuard::capture(btn);
            btn.set_sensitive(false);
            let cfg = template.to_block_config();
            let (ctx2, btn2, fallbacks) = (ctx.clone(), btn.clone(), fallbacks.clone());
            ctx.act(
                move |c| c.create_block(cfg, None),
                move |res| {
                    btn2.set_sensitive(true);
                    if res.is_some() {
                        ctx2.toast(&format!("Added “{}” block", template.name));
                    }
                    let fbs = fallbacks.borrow();
                    let refs: Vec<&gtk::Widget> = fbs.iter().collect();
                    focus_guard.restore_or_fallback(&refs);
                },
            );
        });
    }

    let customize_btn = text_button("Customize", &[]);
    customize_btn.set_tooltip_text(Some(&format!("Customize {} before saving", template.name)));
    a11y::set_label(
        &customize_btn,
        &format!("Customize {} block", template.name),
    );
    {
        let ctx = ctx.clone();
        customize_btn.connect_clicked(move |_| {
            editor::open_draft(&ctx, template.to_block_config());
        });
    }

    actions.append(&add_btn);
    actions.append(&customize_btn);
    card.append(&actions);

    card
}

/// Reusable "Quick start" section rendering starter block cards in a responsive
/// grid (2 columns on wide screens, 1 column under the narrow breakpoint).
pub struct StarterSection {
    ctx: Rc<Ctx>,
    group: adw::PreferencesGroup,
    flow: gtk::FlowBox,
    last_caps: Cell<Option<(bool, bool)>>,
    focus_fallbacks: Rc<RefCell<Vec<gtk::Widget>>>,
}

impl StarterSection {
    pub fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Quick start")
            .description("Add a ready-made block in one click, or customize it first.")
            .visible(false)
            .build();
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .css_classes(["starters"])
            .build();
        ctx.narrow
            .add_setter(&flow, "min-children-per-line", Some(&1u32.to_value()));
        ctx.narrow
            .add_setter(&flow, "max-children-per-line", Some(&1u32.to_value()));
        group.add(&flow);

        Self {
            ctx: ctx.clone(),
            group,
            flow,
            last_caps: Cell::new(None),
            focus_fallbacks: Rc::default(),
        }
    }

    pub fn set_focus_fallbacks(&self, fallbacks: Vec<gtk::Widget>) {
        *self.focus_fallbacks.borrow_mut() = fallbacks;
    }

    pub fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    /// Update visibility and rebuild cards if website/app capabilities changed.
    pub fn sync(&self, empty: bool, caps: &Capabilities) {
        let caps_key = (caps.websites, caps.apps);
        let templates = available_templates(caps);
        if self.last_caps.get() != Some(caps_key) {
            self.last_caps.set(Some(caps_key));
            while let Some(child) = self.flow.first_child() {
                self.flow.remove(&child);
            }
            for template in &templates {
                let card = starter_card(&self.ctx, template, caps, &self.focus_fallbacks);
                let item = gtk::FlowBoxChild::builder()
                    .child(&card)
                    .focusable(false)
                    .build();
                self.flow.insert(&item, -1);
            }
        }
        self.group.set_visible(empty && !templates.is_empty());
    }
}

#[cfg(test)]
mod tests;
