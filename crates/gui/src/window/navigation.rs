//! Sidebar navigation, split view construction, service status indicator, and window actions.

use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::protocol::{Capabilities, Status};
use gtk::gio;

use super::ctx::Ctx;
use crate::a11y;
use crate::util::{decorative_icon, hbox, start_label, vbox};

pub(super) struct NavItem {
    pub(super) name: &'static str,
    pub(super) title: &'static str,
    pub(super) icon: &'static str,
    pub(super) action: &'static str,
}

pub(super) const NAV: &[NavItem] = &[
    NavItem {
        name: "focus",
        title: "Focus",
        icon: "dw-focus-symbolic",
        action: "nav-focus",
    },
    NavItem {
        name: "coach",
        title: "Coach",
        icon: "dw-owl-symbolic",
        action: "nav-coach",
    },
    NavItem {
        name: "freeze",
        title: "Freeze",
        icon: "dw-snowflake-symbolic",
        action: "nav-freeze",
    },
    NavItem {
        name: "stats",
        title: "Statistics",
        icon: "dw-chart-symbolic",
        action: "nav-stats",
    },
    NavItem {
        name: "settings",
        title: "Settings",
        icon: "dw-gear-symbolic",
        action: "nav-settings",
    },
];

fn sidebar_row(item: &NavItem) -> gtk::ListBoxRow {
    let b = hbox(12).margin_top(2).margin_bottom(2).build();
    append!(b; decorative_icon(item.icon), start_label(item.title).build());
    let row = gtk::ListBoxRow::builder().child(&b).name(item.name).build();
    a11y::set_label(&row, item.title);
    row
}

pub(super) fn page_visible(name: &str, caps: &Capabilities, _status: Option<&Status>) -> bool {
    match name {
        "freeze" => caps.freeze,
        _ => NAV.iter().any(|i| i.name == name),
    }
}

pub(super) fn resolve_page(
    name: &str,
    caps: &Capabilities,
    status: Option<&Status>,
) -> &'static NavItem {
    match NAV.iter().find(|i| i.name == name) {
        Some(item) if page_visible(item.name, caps, status) => item,
        _ => &NAV[0],
    }
}

fn find_row(list: &gtk::ListBox, name: &str) -> Option<gtk::ListBoxRow> {
    let mut i = 0;
    while let Some(row) = list.row_at_index(i) {
        if row.widget_name() == name {
            return Some(row);
        }
        i += 1;
    }
    None
}

/// Closes the menus that are open in `page`. Otherwise they would open again together with it, and
/// GTK would look for the keyboard focus in them.
fn close_menus(page: &gtk::Widget) {
    let mut next = page.first_child();
    while let Some(widget) = next {
        next = widget.next_sibling();
        match widget.downcast_ref::<gtk::Popover>() {
            Some(menu) => menu.popdown(),
            None => close_menus(&widget),
        }
    }
}

pub(super) fn navigate_to(
    list: &gtk::ListBox,
    stack: &gtk::Stack,
    content: &adw::NavigationPage,
    split: &adw::NavigationSplitView,
    ctx: &Ctx,
    name: &str,
) {
    let caps = ctx.store.capabilities();
    let status = ctx.store.status();
    let mut item = resolve_page(name, &caps, status.as_deref());
    let mut target_row = find_row(list, item.name).filter(|row| row.get_visible());
    if target_row.is_none() {
        item = &NAV[0];
        target_row = find_row(list, item.name);
    }
    let prev_page = stack.visible_child();
    let focus_in_prev = prev_page
        .as_ref()
        .is_some_and(crate::util::has_focus_within);
    if let Some(page) = prev_page.as_ref()
        && stack.visible_child_name().as_deref() != Some(item.name)
    {
        close_menus(page);
    }
    ctx.set_current_page(item.name);
    if let Some(row) = &target_row {
        list.select_row(Some(row));
    }
    stack.set_visible_child_name(item.name);
    content.set_title(item.title);
    split.set_show_content(true);
    if focus_in_prev {
        let next_page = stack.visible_child();
        if next_page.as_ref() != prev_page.as_ref() {
            let focused_page = next_page
                .as_ref()
                .is_some_and(|next| next.child_focus(gtk::DirectionType::TabForward));
            if !focused_page && let Some(row) = target_row.or_else(|| list.selected_row()) {
                let _ = row.grab_focus();
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct NavShell {
    pub(super) split: adw::NavigationSplitView,
    pub(super) list: gtk::ListBox,
    stack: gtk::Stack,
    content: adw::NavigationPage,
    service_dot: gtk::Box,
    service_label: gtk::Label,
}

impl NavShell {
    pub(super) fn build(ctx: &Rc<Ctx>, stack: gtk::Stack, content: adw::NavigationPage) -> Self {
        let list = build_sidebar_list();
        let (service, service_dot, service_label) = build_service_status();
        let sidebar = build_sidebar_page(&list, &service);

        let split = adw::NavigationSplitView::builder()
            .sidebar(&sidebar)
            .content(&content)
            .min_sidebar_width(200.0)
            .max_sidebar_width(260.0)
            .build();
        ctx.when_narrow(&split, "collapsed", true);

        let nav = Self {
            split,
            list,
            stack,
            content,
            service_dot,
            service_label,
        };
        nav.wire_navigation(ctx);
        nav.navigate(ctx, NAV[0].name);
        nav
    }

    fn wire_navigation(&self, ctx: &Rc<Ctx>) {
        self.list
            .connect_row_activated(with!([nav_activate = self, ctx], move |_, row| {
                nav_activate.navigate(&ctx, row.widget_name().as_str());
            }));

        ctx.set_go_to(Box::new(with!([nav_go = self, ctx], move |name: &str| {
            nav_go.navigate(&ctx, name);
        })));
    }

    pub(super) fn navigate(&self, ctx: &Ctx, name: &str) {
        navigate_to(
            &self.list,
            &self.stack,
            &self.content,
            &self.split,
            ctx,
            name,
        );
    }

    pub(super) fn sync_visibility(&self, ctx: &Ctx, caps: &Capabilities, status: &Status) {
        // Pages for features this OS doesn't have stay out of the way.
        let mut i = 0;
        while let Some(row) = self.list.row_at_index(i) {
            let visible = page_visible(row.widget_name().as_str(), caps, Some(status));
            row.set_visible(visible);
            i += 1;
        }
        if let Some(current) = self.stack.visible_child_name()
            && !page_visible(current.as_str(), caps, Some(status))
        {
            self.navigate(ctx, NAV[0].name);
        }
    }

    pub(super) fn focus_fallbacks(&self) -> Vec<gtk::Widget> {
        let mut fallbacks = Vec::with_capacity(3);
        if let Some(page) = self.stack.visible_child() {
            fallbacks.push(page);
        }
        if let Some(row) = self.list.selected_row() {
            fallbacks.push(row.upcast());
        }
        fallbacks.push(self.list.clone().upcast());
        fallbacks
    }

    pub(super) fn set_service_connecting(&self) {
        self.service_dot.remove_css_class("offline");
        self.service_label.set_label("Connecting…");
    }

    pub(super) fn set_service_online(&self, status: &Status) {
        let now = deepwork_core::now();
        let n = status.blocks.iter().filter(|b| b.enforcing).count();
        self.service_dot.remove_css_class("offline");
        let label = if status.frozen_until > now {
            "Frozen".to_string()
        } else if n > 0 {
            format!(
                "Protecting you · {}",
                crate::util::plural(n, "block", "blocks")
            )
        } else {
            "Service running".to_string()
        };
        self.service_label.set_label(&label);
    }

    pub(super) fn set_service_offline(&self, label: &str) {
        self.service_dot.add_css_class("offline");
        self.service_label.set_label(label);
    }
}

fn build_sidebar_list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_activate_on_single_click(true);
    list.add_css_class("navigation-sidebar");
    a11y::set_label(&list, "Pages");
    for item in NAV {
        list.append(&sidebar_row(item));
    }
    list
}

fn build_service_status() -> (gtk::Box, gtk::Box, gtk::Label) {
    let service_dot = gtk::Box::builder().valign(gtk::Align::Center).build();
    service_dot.add_css_class("status-dot");
    let service_label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let service = a11y::status_region(10, "Service status");
    service.add_css_class("service-status");
    append!(service; service_dot, service_label);
    (service, service_dot, service_label)
}

fn build_sidebar_page(list: &gtk::ListBox, service: &gtk::Box) -> adw::NavigationPage {
    let menu = gio::Menu::new();
    menu.append(Some("Keyboard shortcuts"), Some("app.shortcuts"));
    menu.append(Some("Blocking limits"), Some("app.blocking-limits"));
    menu.append(Some("About DeepWork"), Some("app.about"));
    menu.append(Some("Quit"), Some("app.quit"));
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Main menu")
        .menu_model(&menu)
        .primary(true)
        .build();
    a11y::set_label(&menu_btn, "Main menu");

    let side_header = adw::HeaderBar::new();
    side_header.pack_end(&menu_btn);

    let side_box = vbox(0).build();
    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    append!(side_box; a11y::navigation_landmark(&scroller, "Primary navigation"), service);

    let side_tv = adw::ToolbarView::new();
    side_tv.add_top_bar(&side_header);
    side_tv.set_content(Some(&side_box));
    adw::NavigationPage::builder()
        .title("DeepWork")
        .child(&side_tv)
        .build()
}

pub(super) fn register_actions(ctx: &Rc<Ctx>) {
    let mut actions = Vec::with_capacity(NAV.len() + 1);
    actions.push(
        gio::ActionEntry::builder("new-block")
            .activate(with!([ctx], move |_, _, _| {
                if ctx.store.online() {
                    crate::editor::open(&ctx, None);
                }
            }))
            .build(),
    );
    for item in NAV {
        actions.push(build_nav_action(ctx, item));
    }
    ctx.window.add_action_entries(actions);
}

fn build_nav_action(ctx: &Rc<Ctx>, item: &NavItem) -> gio::ActionEntry<adw::ApplicationWindow> {
    let ctx = ctx.clone();
    let page = item.name;
    gio::ActionEntry::builder(item.action)
        .activate(move |_, _, _| {
            if !ctx.store.online() {
                return;
            }
            let caps = ctx.store.capabilities();
            let status = ctx.store.status();
            if page_visible(page, &caps, status.as_deref()) {
                ctx.go(page);
            }
        })
        .build()
}
