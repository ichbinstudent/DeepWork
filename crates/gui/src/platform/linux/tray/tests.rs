use super::*;
use crate::platform::tray_menu::test_util::*;

#[test]
fn menu_layout_ids() {
    let (_, items) = compute(
        Some(&status(vec![block(true, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    let m = Menu::build(items);
    let (id, _, children) = m.layout(0, -1);
    assert_eq!(id, 0);
    assert!(!children.is_empty());
    let v = (1u32, m.layout(0, -1)).to_variant();
    assert_eq!(v.type_().as_str(), "(u(ia{sv}av))");
    // every id resolves
    for (id, _, kids) in &m.items {
        assert!(m.get(*id).is_some());
        for k in kids {
            assert!(m.get(*k).is_some());
        }
    }
}

#[test]
fn menu_ids_are_never_used_for_another_item() {
    let items = |b, now| compute(Some(&status(vec![b])), None, now, Some(true), false).1;
    let ids = |m: &Menu| m.items.iter().map(|i| i.0).collect::<Vec<_>>();
    let idle = Menu::build(items(block(false, false), 0.0));
    let active = idle.rebuilt(items(block(true, false), 0.0));
    let idle_again = active.rebuilt(items(block(false, false), 0.0));
    for (before, after) in [(&idle, &active), (&active, &idle_again)] {
        assert!(after.changes_since(before).is_none());
        for id in ids(before).into_iter().filter(|id| *id != 0) {
            assert!(after.get(id).is_none(), "{id} is used again");
        }
    }
}

#[test]
fn a_countdown_only_changes_labels() {
    let items = |now| {
        compute(
            Some(&status(vec![block(true, false)])),
            None,
            now,
            Some(true),
            false,
        )
        .1
    };
    let before = Menu::build(items(0.0));
    let after = before.rebuilt(items(120.0));
    let changes = after.changes_since(&before).expect("same items");
    assert!(!changes.is_empty());
    for (id, props) in &changes {
        assert_eq!(
            before.get(*id).unwrap().1.action,
            after.get(*id).unwrap().1.action
        );
        assert_eq!(props.keys().collect::<Vec<_>>(), ["label"]);
    }
    let args = (changes, Vec::<(i32, Vec<String>)>::new()).to_variant();
    assert_eq!(args.type_().as_str(), "(a(ia{sv})a(ias))");

    // The next different menu starts after all ids given out so far.
    let last = after.last_id;
    assert_eq!(last, before.last_id);
    let other = after.rebuilt(vec![Item::info("Offline")]);
    assert_eq!(other.items[1].0, last + 1);
}

#[test]
fn submenus_can_be_announced_level_by_level() {
    let (_, items) = compute(
        Some(&status(vec![block(false, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    let m = Menu::build(items);
    let labels = |ids: &[i32]| -> Vec<String> {
        ids.iter()
            .map(|id| m.get(*id).unwrap().1.label.clone())
            .collect()
    };
    let top = m.submenus(0);
    assert_eq!(labels(&top), ["Start a block", "Freeze computer"]);
    let blocks = m.submenus(top[0]);
    assert_eq!(blocks.len(), 1);
    assert!(m.submenus(blocks[0]).is_empty());
    assert!(m.submenus(9_999).is_empty());
}

#[test]
fn timer_is_offered_where_the_desktop_can_show_it() {
    for desktop in [None, Some("GNOME"), Some("ubuntu:GNOME"), Some("MATE")] {
        assert!(shows_labels(desktop), "{desktop:?}");
    }
    for desktop in ["KDE", "kde", "XFCE", "Some:KDE"] {
        assert!(!shows_labels(Some(desktop)), "{desktop}");
    }
}

#[test]
fn xml_declares_icon_accessible_desc() {
    let node = gio::DBusNodeInfo::for_xml(XML).expect("valid D-Bus XML");
    let iface = node
        .lookup_interface(ITEM_IFACE)
        .expect("StatusNotifierItem interface");
    assert!(iface.lookup_property("IconAccessibleDesc").is_some());
    assert!(XML.contains(r#"<property name="IconAccessibleDesc" type="s" access="read"/>"#));
}

#[test]
fn item_property_serves_icon_accessible_desc() {
    let mut on_break = block(true, false);
    on_break.enforcing = false;
    on_break.on_break = true;
    on_break.paused = true;
    on_break.pause_until = 300.0;

    let mut frozen_status = status(vec![]);
    frozen_status.frozen_until = 1800.0;

    let cases = [
        compute(None, None, 0.0, Some(true), false).0,
        compute(
            Some(&status(vec![block(false, false)])),
            None,
            0.0,
            Some(true),
            false,
        )
        .0,
        compute(
            Some(&status(vec![block(true, false)])),
            None,
            0.0,
            Some(true),
            false,
        )
        .0,
        compute(
            Some(&status(vec![block(true, true)])),
            None,
            0.0,
            Some(true),
            false,
        )
        .0,
        compute(Some(&status(vec![on_break])), None, 0.0, Some(true), false).0,
        compute(Some(&frozen_status), None, 0.0, Some(true), false).0,
    ];

    for look in cases {
        let val = item_property_from_look(
            &look,
            std::path::Path::new("/tmp"),
            &HashMap::new(),
            "IconAccessibleDesc",
        );
        assert_eq!(
            val.get::<String>().as_deref(),
            Some(look.accessible_desc.as_str())
        );
    }
}

#[test]
fn look_change_signals_emits_icon_and_tooltip_on_accessible_desc_change() {
    let (old, _) = compute(
        Some(&status(vec![block(true, true)])),
        None,
        0.0,
        Some(true),
        false,
    );
    let mut new = old.clone();
    assert_eq!(look_change_signals(&old, &new), LookSignals::default());

    new.accessible_desc = "DeepWork — Blocking until 01:05 · locked (1h 04m left)".into();
    let signals = look_change_signals(&old, &new);
    assert!(signals.new_icon);
    assert!(signals.new_tooltip);
    assert!(!signals.new_title);
    assert!(!signals.new_label);
}

#[test]
fn menu_props_includes_lock_label_and_icon() {
    let (_, items) = compute(
        Some(&status(vec![block(true, true), block(false, false)])),
        None,
        0.0,
        Some(true),
        false,
    );
    let m = Menu::build(items);
    let locked_active_id = m
        .items
        .iter()
        .find(|(_, item, _)| item.label.contains("(Locked)"))
        .map(|(id, _, _)| *id)
        .expect("locked active submenu");
    let active_props = m.props(locked_active_id);
    assert_eq!(
        active_props
            .get("icon-name")
            .and_then(|v| v.get::<String>()),
        Some(crate::platform::tray_menu::LOCK_ICON.to_string())
    );
    assert!(
        active_props
            .get("label")
            .and_then(|v| v.get::<String>())
            .is_some_and(|l| l.contains("(Locked)"))
    );

    let locked_idle_id = m
        .items
        .iter()
        .find(|(_, item, _)| item.label.contains("(Lock: Random text)"))
        .map(|(id, _, _)| *id)
        .expect("locked idle submenu");
    let idle_props = m.props(locked_idle_id);
    assert_eq!(
        idle_props.get("icon-name").and_then(|v| v.get::<String>()),
        Some(crate::platform::tray_menu::LOCK_ICON.to_string())
    );
    assert_eq!(
        idle_props.get("label").and_then(|v| v.get::<String>()),
        Some("Social (Lock: Random text)".to_string())
    );
}
