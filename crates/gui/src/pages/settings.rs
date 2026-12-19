//! "Settings" page: how deep website blocking goes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::Settings;

use crate::backup;
use crate::util::{FormError, rebuild_listbox, set_row_key};
use crate::window::Ctx;

/// What DeepWork can't stop on this OS.
#[cfg(not(windows))]
const LIMITS: &[(&str, &str)] = &[
    (
        "Administrator access",
        "Anyone with sudo can stop the service, except while a hardcore block runs. Locks \
         make giving up harder, not impossible.",
    ),
    (
        "Booting something else",
        "Even hardcore mode can't stop a live USB stick or an edited boot menu. A firmware \
         (BIOS) password and a boot loader password close that gap.",
    ),
    (
        "VPNs, proxies and Tor",
        "Apps that tunnel all traffic elsewhere bypass local blocking. Block those apps if they tempt you.",
    ),
    (
        "Encrypted Client Hello",
        "Some sites hide their name from the filter when the browser uses encrypted DNS. Blocking \
         encrypted DNS prevents most of this.",
    ),
];

/// What DeepWork can't stop on this OS.
#[cfg(windows)]
const LIMITS: &[(&str, &str)] = &[
    (
        "Administrator access",
        "Any administrator can stop the service or edit the hosts file. Locks make giving up \
         harder, not impossible. Use a standard account day to day to make it harder still.",
    ),
    (
        "Other browsers",
        "Chrome, Edge, Brave and Firefox block sites through their policies, even behind a VPN \
         extension. Other browsers rely on the hosts file, which VPNs and proxies get around.",
    ),
    (
        "VPN and proxy apps",
        "Apps that tunnel all traffic elsewhere bypass the hosts file. Block those websites too.",
    ),
];

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 24);

    let group = adw::PreferencesGroup::builder()
        .title("Website blocking")
        .description(
            "Extra protection that kicks in while a block with websites is running. \
             Nothing changes while no websites are blocked.",
        )
        .build();
    let doh = adw::SwitchRow::builder()
        .title("Block encrypted DNS")
        .subtitle(
            "Stops browsers and apps from using DNS over HTTPS or TLS servers (Cloudflare, Google, \
             Quad9, NextDNS…) to look up blocked sites. Recommended.",
        )
        .build();
    let filter = adw::SwitchRow::builder()
        .title("Filter all web traffic")
        .subtitle(
            "Checks the site name of every web connection, so blocks also work in Flatpak \
             browsers, with custom DNS or direct IP addresses. Nothing is decrypted. Connections \
             that don't name their site are refused, and HTTP/3 is turned off while filtering, \
             so browsers use regular HTTPS.",
        )
        .build();
    let status = adw::ActionRow::builder().title("Status").build();
    status.add_css_class("property");
    let status_icon = gtk::Image::new();
    status.add_prefix(&status_icon);
    let settings_error = FormError::unbound();
    group.add(&doh);
    group.add(&filter);
    group.add(&status);
    group.add(settings_error.widget());
    content.append(&group);

    // Only shown while a hardcore block runs.
    let hardcore = adw::PreferencesGroup::builder()
        .title("Hardcore mode")
        .build();
    let hc_row = adw::ActionRow::builder()
        .title("Administrator rights are off")
        .build();
    hc_row.add_prefix(&gtk::Image::from_icon_name("changes-prevent-symbolic"));
    hardcore.add(&hc_row);
    let hc_warnings = gtk::ListBox::new();
    hc_warnings.add_css_class("boxed-list");
    hc_warnings.set_selection_mode(gtk::SelectionMode::None);
    hc_warnings.set_margin_top(12);
    hardcore.add(&hc_warnings);
    content.append(&hardcore);

    let backup_group = adw::PreferencesGroup::builder()
        .title("Backup and transfer")
        .description(
            "Export your blocks, schedules, settings, and statistics to a JSON file, or restore \
             from a backup on another device.",
        )
        .build();
    let include_stats = adw::SwitchRow::builder()
        .title("Include statistics")
        .subtitle("Also include daily focus and blocked-app history when exporting")
        .active(true)
        .build();
    let export_row = adw::ActionRow::builder()
        .title("Export configuration")
        .subtitle("Save blocks, schedules, and settings to a JSON file")
        .activatable(true)
        .build();
    let export_btn = gtk::Button::builder()
        .label("Export…")
        .valign(gtk::Align::Center)
        .build();
    export_row.add_suffix(&export_btn);
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_btn.connect_clicked(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    {
        let (ctx, include_stats) = (ctx.clone(), include_stats.clone());
        export_row.connect_activated(move |_| {
            backup::export_dialog(&ctx, include_stats.is_active(), "deepwork-backup.json");
        });
    }
    let import_row = adw::ActionRow::builder()
        .title("Import configuration")
        .subtitle("Merge or replace blocks and settings from a JSON backup")
        .activatable(true)
        .build();
    let import_btn = gtk::Button::builder()
        .label("Import…")
        .valign(gtk::Align::Center)
        .build();
    import_row.add_suffix(&import_btn);
    {
        let ctx = ctx.clone();
        import_btn.connect_clicked(move |_| backup::import_dialog(&ctx));
    }
    {
        let ctx = ctx.clone();
        import_row.connect_activated(move |_| backup::import_dialog(&ctx));
    }
    backup_group.add(&include_stats);
    backup_group.add(&export_row);
    backup_group.add(&import_row);
    content.append(&backup_group);

    let limits = adw::PreferencesGroup::builder()
        .title("What can still get through")
        .build();
    for &(title, text) in LIMITS {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(text)
            .build();
        limits.add(&row);
    }
    content.append(&limits);

    let help = adw::PreferencesGroup::builder().title("Help").build();
    let troubleshooting = adw::ActionRow::builder()
        .title("Troubleshooting guide")
        .subtitle("Service status, access errors, and blocking checks")
        .activatable(true)
        .build();
    troubleshooting.add_suffix(&crate::util::decorative_icon("adw-external-link-symbolic"));
    {
        let window = ctx.window.clone();
        troubleshooting.connect_activated(move |_| {
            gtk::UriLauncher::new(crate::TROUBLESHOOTING_URL).launch(
                Some(&window),
                gtk::gio::Cancellable::NONE,
                |_| {},
            );
        });
    }
    help.add(&troubleshooting);
    content.append(&help);

    // Programmatic updates must not be sent back to the daemon.
    let syncing = Rc::new(Cell::new(false));
    let in_flight = Rc::new(Cell::new(false));
    let send = {
        let (ctx, doh, filter, syncing, in_flight, settings_error) = (
            ctx.clone(),
            doh.clone(),
            filter.clone(),
            syncing.clone(),
            in_flight.clone(),
            settings_error.clone(),
        );
        move |target: &adw::SwitchRow| {
            if syncing.get() || in_flight.get() {
                return;
            }
            settings_error.clear();
            in_flight.set(true);
            doh.set_sensitive(false);
            filter.set_sensitive(false);
            let settings = Settings {
                block_doh: doh.is_active(),
                https_filter: filter.is_active(),
            };
            let (ctx2, doh, filter, syncing, in_flight, settings_error, target) = (
                ctx.clone(),
                doh.clone(),
                filter.clone(),
                syncing.clone(),
                in_flight.clone(),
                settings_error.clone(),
                target.clone(),
            );
            ctx.store.run_and_refresh(
                move |c| c.set_settings(settings),
                move |res| {
                    in_flight.set(false);
                    let caps = ctx2.store.capabilities();
                    doh.set_sensitive(caps.encrypted_dns);
                    filter.set_sensitive(caps.https_filter);
                    // Sync with the real daemon state (rolls back on refusal).
                    if let Some(s) = ctx2.store.status() {
                        syncing.set(true);
                        doh.set_active(s.settings.block_doh);
                        filter.set_active(s.settings.https_filter);
                        syncing.set(false);
                    }
                    if let Err(e) = res {
                        settings_error.set_for(&target, &e.to_string());
                    }
                },
            );
        }
    };
    {
        let send = send.clone();
        doh.connect_active_notify(move |row| send(row));
    }
    filter.connect_active_notify(move |row| send(row));

    let prev_warnings: RefCell<Option<Vec<String>>> = RefCell::new(None);
    let update = {
        let ctx = ctx.clone();
        let group = group.clone();
        move || {
            let Some(s) = ctx.store.status() else { return };
            let caps = ctx.store.capabilities();
            if !in_flight.get() {
                syncing.set(true);
                doh.set_active(s.settings.block_doh);
                filter.set_active(s.settings.https_filter);
                syncing.set(false);
                doh.set_sensitive(caps.encrypted_dns);
                filter.set_sensitive(caps.https_filter);
            }
            let net = &s.net;
            // Nothing to switch on this OS: leave the section out. (On Linux
            // it stays, to explain what's missing, e.g. nftables.)
            group.set_visible(caps.os == "Linux" || caps.encrypted_dns || caps.https_filter);
            let (icon, text, fw_state, fw_spoken, fw_priority, fw_alert) = if !net
                .firewall_available
                && caps.os != "Linux"
            {
                let msg = format!("Not available on {} yet", caps.os);
                (
                    "dialog-warning-symbolic",
                    msg.clone(),
                    "unavailable_os".to_string(),
                    format!("Website protection is not available on {} yet.", caps.os),
                    gtk::AccessibleAnnouncementPriority::Medium,
                    false,
                )
            } else if !net.firewall_available {
                let msg = "Not available: the service needs the nft command (nftables) and must run as root".to_string();
                (
                        "dialog-warning-symbolic",
                        msg,
                        "unavailable_nft".to_string(),
                        "Firewall error: website protection is not available because the service needs nftables and root privileges.".to_string(),
                        gtk::AccessibleAnnouncementPriority::High,
                        false,
                    )
            } else if let Some(e) = &net.error {
                let first = e.lines().next().unwrap_or(e).to_string();
                (
                    "dialog-warning-symbolic",
                    first.clone(),
                    format!("error:{first}"),
                    format!("Firewall error: {first}"),
                    gtk::AccessibleAnnouncementPriority::High,
                    true,
                )
            } else if net.filtering {
                let doh_suffix = if net.doh_blocked {
                    " and blocking encrypted DNS"
                } else {
                    ""
                };
                (
                    "security-high-symbolic",
                    format!(
                        "Filtering web traffic{doh_suffix} · {} connections refused so far",
                        net.filtered_connections
                    ),
                    format!("filtering:{}", net.doh_blocked),
                    format!("Filtering web traffic{doh_suffix}."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                    false,
                )
            } else if net.doh_blocked {
                (
                    "security-medium-symbolic",
                    "Blocking encrypted DNS".to_string(),
                    "doh".to_string(),
                    "Blocking encrypted DNS.".to_string(),
                    gtk::AccessibleAnnouncementPriority::Medium,
                    false,
                )
            } else {
                (
                    "security-low-symbolic",
                    "Waiting for the next website block".to_string(),
                    "waiting".to_string(),
                    "Waiting for the next website block.".to_string(),
                    gtk::AccessibleAnnouncementPriority::Medium,
                    false,
                )
            };
            status_icon.set_icon_name(Some(icon));
            status.set_subtitle(&text);
            if fw_alert {
                ctx.announce_alert("firewall", &fw_state, Some(&fw_spoken), fw_priority);
            } else {
                ctx.announce_change("firewall", &fw_state, Some(&fw_spoken), fw_priority);
            }

            let hc = &s.hardcore;
            let hc_active = hc.until > s.now;
            hardcore.set_visible(hc_active);
            let hc_until = deepwork_core::format_time(hc.until);
            let hc_subtitle = format!(
                "Nobody can use sudo, su, pkexec or admin passwords until {hc_until}{}.",
                if net.tunnels_blocked {
                    ". VPN tunnels are refused"
                } else {
                    ""
                }
            );
            hc_row.set_subtitle(&hc_subtitle);
            if hc_active {
                ctx.announce_change(
                    "hardcore_state",
                    &format!("active:{hc_until}:{}", net.tunnels_blocked),
                    Some(&format!("Hardcore mode active. {hc_subtitle}")),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            } else {
                ctx.announce_change(
                    "hardcore_state",
                    "inactive",
                    Some("Hardcore mode ended."),
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            if prev_warnings.borrow().as_deref() != Some(hc.warnings.as_slice()) {
                *prev_warnings.borrow_mut() = Some(hc.warnings.clone());
                rebuild_listbox(
                    &hc_warnings,
                    &[hc_row.upcast_ref(), doh.upcast_ref()],
                    |list| {
                        list.set_visible(!hc.warnings.is_empty());
                        for w in &hc.warnings {
                            let row = adw::ActionRow::builder()
                                .title("Still open")
                                .subtitle(gtk::glib::markup_escape_text(w).as_str())
                                .build();
                            set_row_key(&row, w);
                            row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
                            list.append(&row);
                        }
                    },
                );
            }
            if hc_active && !hc.warnings.is_empty() {
                let state = hc.warnings.join("\n");
                let msg = format!("Warning: still open: {}", hc.warnings.join(". "));
                ctx.announce_alert(
                    "hardcore_warnings",
                    &state,
                    Some(&msg),
                    gtk::AccessibleAnnouncementPriority::High,
                );
            } else {
                ctx.record_announcement_state("hardcore_warnings", "");
            }
        }
    };
    update();
    ctx.store.subscribe_ui(update);

    crate::pages::page_shell(&content, &header).upcast()
}
