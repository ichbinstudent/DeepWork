use super::*;

#[test]
fn semantic_widget_helpers_expose_expected_roles() {
    crate::util::tests::run_on_gtk_thread(|| {
        // heading_label
        let heading = heading_label("Focus time, last 14 days", 2, "heading");
        assert_eq!(heading.accessible_role(), gtk::AccessibleRole::Heading);
        assert_eq!(heading.label().as_str(), "Focus time, last 14 days");
        assert!(heading.has_css_class("heading"));

        // stat_tile
        let (tile, value) = stat_tile("FOCUSED TODAY");
        assert_eq!(tile.accessible_role(), gtk::AccessibleRole::Group);
        assert!(tile.has_css_class("stat-tile"));
        assert!(value.has_css_class("stat-value"));
        assert!(value.wraps());
        assert_eq!(value.wrap_mode(), gtk::pango::WrapMode::WordChar);
        let first = tile
            .first_child()
            .and_downcast::<gtk::Label>()
            .expect("stat tile label child");
        assert_eq!(first.label().as_str(), "FOCUSED TODAY");
        assert!(first.has_css_class("stat-label"));
        assert!(first.wraps());
        assert_eq!(first.wrap_mode(), gtk::pango::WrapMode::WordChar);

        // stat_tile_with_subtitle
        let (sub_tile, sub_value) = stat_tile_with_subtitle("DAY STREAK", "10m+ daily focus");
        assert_eq!(sub_tile.accessible_role(), gtk::AccessibleRole::Group);
        assert!(sub_tile.has_css_class("stat-tile"));
        assert!(sub_value.has_css_class("stat-value"));
        let last = sub_tile
            .last_child()
            .and_downcast::<gtk::Label>()
            .expect("stat tile subtitle child");
        assert_eq!(last.label().as_str(), "10m+ daily focus");
        assert!(last.has_css_class("caption"));
        assert!(last.has_css_class("muted-text"));
        assert_eq!(last.wrap_mode(), gtk::pango::WrapMode::WordChar);

        // stat_tile_with_dynamic_subtitle
        let (dyn_tile, dyn_value, dyn_sub) =
            stat_tile_with_dynamic_subtitle("WEBSITES BLOCKED (7D)");
        assert_eq!(dyn_tile.accessible_role(), gtk::AccessibleRole::Group);
        assert!(dyn_tile.has_css_class("stat-tile"));
        assert!(dyn_value.has_css_class("stat-value"));
        assert!(dyn_sub.has_css_class("caption"));
        assert!(dyn_sub.has_css_class("muted-text"));
        assert!(!dyn_sub.get_visible());
        set_stat_tile_subtitle(
            &dyn_tile,
            &dyn_value,
            &dyn_sub,
            Some("Counting requires Filter all web traffic"),
        );
        assert!(dyn_sub.get_visible());
        assert_eq!(
            dyn_sub.label().as_str(),
            "Counting requires Filter all web traffic"
        );
        set_stat_tile_subtitle(&dyn_tile, &dyn_value, &dyn_sub, None);
        assert!(!dyn_sub.get_visible());
        assert_eq!(dyn_sub.label().as_str(), "");

        // label_container
        let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
        label_container(&card, gtk::AccessibleRole::Group, &heading);
        assert_eq!(card.accessible_role(), gtk::AccessibleRole::Group);

        // labeled_pill
        let count_pill = labeled_pill("5", "", "Blocked 5 times");
        assert_eq!(count_pill.label().as_str(), "5");
        assert!(count_pill.has_css_class("pill-label"));

        // navigation_landmark preserves inner ListBox role
        let list = gtk::ListBox::new();
        let nav = navigation_landmark(&list, "Primary navigation");
        assert_eq!(nav.accessible_role(), gtk::AccessibleRole::Navigation);
        assert_eq!(list.accessible_role(), gtk::AccessibleRole::List);

        // status_region
        let status = status_region(10, "Service status");
        assert_eq!(status.accessible_role(), gtk::AccessibleRole::Status);
        assert_eq!(status.spacing(), 10);

        // radio_group (with adw::ActionRow) and radio_toggle
        let color_row = adw::ActionRow::builder().title("Color").build();
        let group = radio_group(4, &color_row);
        assert_eq!(
            group
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>()
                .accessible_role(),
            gtk::AccessibleRole::RadioGroup
        );
        assert_eq!(group.child_spacing(), 4);
        assert_eq!(group.line_spacing(), 4);

        let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let radio = radio_toggle(&swatch, "blue");
        assert_eq!(radio.accessible_role(), gtk::AccessibleRole::Radio);
        assert_eq!(radio.tooltip_text().as_deref(), Some("blue"));
        crate::util::tests::assert_accessible_label(&radio, "blue");
        crate::util::tests::assert_checked_state(&radio, gtk::AccessibleTristate::False);

        // exit cooldown status region
        let cooldown_box = crate::dialogs::exit_cooldown_status_box();
        assert_eq!(cooldown_box.accessible_role(), gtk::AccessibleRole::Status);
        assert_eq!(cooldown_box.orientation(), gtk::Orientation::Vertical);
        assert_eq!(cooldown_box.halign(), gtk::Align::Center);
    });
}

#[test]
fn consolidated_a11y_wrappers_apply_roles_properties_relations_and_states() {
    crate::util::tests::run_on_gtk_thread(|| {
        let chart = drawing_area(gtk::AccessibleRole::Img);
        assert_eq!(chart.accessible_role(), gtk::AccessibleRole::Img);
        assert!(chart.is_focusable());

        let heading = gtk::Label::new(Some("Focus chart"));
        let desc = gtk::Label::new(Some("14-day summary"));
        let details = gtk::Expander::new(Some("Daily focus data"));

        set_label(&chart, "Focus chart");
        set_description(&chart, "No focus time recorded");
        set_labelled_by(&chart, &[heading.upcast_ref()]);
        set_described_by(&chart, &[desc.upcast_ref()]);
        set_details(&chart, &[details.upcast_ref()]);

        let ring = drawing_area(gtk::AccessibleRole::ProgressBar);
        assert_eq!(ring.accessible_role(), gtk::AccessibleRole::ProgressBar);
        set_progress_range(&ring, 0.0, 100.0);
        set_progress_value(&ring, "Focus progress", 50.0, "25m remaining");

        let decorative = gtk::Label::new(Some("25:00"));
        hide_from_screen_reader(&decorative);
    });
}

#[test]
fn radio_toggle_syncs_checked_state_with_active() {
    crate::util::tests::run_on_gtk_thread(|| {
        let swatch1 = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let swatch2 = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let radio1 = radio_toggle(&swatch1, "Color: blue");
        let radio2 = radio_toggle(&swatch2, "Color: green");
        radio2.set_group(Some(&radio1));

        crate::util::tests::assert_accessible_label(&radio1, "Color: blue");
        crate::util::tests::assert_accessible_label(&radio2, "Color: green");
        crate::util::tests::assert_checked_state(&radio1, gtk::AccessibleTristate::False);
        crate::util::tests::assert_checked_state(&radio2, gtk::AccessibleTristate::False);

        radio1.set_active(true);
        crate::util::tests::assert_checked_state(&radio1, gtk::AccessibleTristate::True);
        crate::util::tests::assert_checked_state(&radio2, gtk::AccessibleTristate::False);

        radio2.set_active(true);
        crate::util::tests::assert_checked_state(&radio1, gtk::AccessibleTristate::False);
        crate::util::tests::assert_checked_state(&radio2, gtk::AccessibleTristate::True);

        radio2.set_active(false);
        crate::util::tests::assert_checked_state(&radio2, gtk::AccessibleTristate::False);
    });
}

#[test]
fn exit_cooldown_phase_transitions_announce_once_per_state() {
    use crate::announce::Announcer;
    use crate::dialogs::{
        EXIT_COOLDOWN_ANNOUNCE_KEY, ExitCooldownPhase, describe_exit_cooldown,
        format_grace_remaining,
    };
    use deepwork_core::model::EXIT_COOLDOWN_GRACE;

    assert_eq!(format_grace_remaining(270), "4m 30s");
    assert_eq!(format_grace_remaining(300), "5m");
    assert_eq!(format_grace_remaining(45), "45s");

    let mut announcer = Announcer::new();
    announcer.record(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        ExitCooldownPhase::Starting.state_key(),
    );

    // Starting state stays silent.
    let v_start = describe_exit_cooldown(0.0, 100.0, false);
    assert_eq!(v_start.phase, ExitCooldownPhase::Starting);
    assert!(!v_start.can_stop);
    assert!(!v_start.show_extend);
    assert!(!announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_start.phase.state_key(), false));

    // Cooldown starts: announces once at Medium priority, repeated 250ms ticks stay silent.
    let until = 130.0;
    let v_count1 = describe_exit_cooldown(until, 100.25, true);
    assert_eq!(v_count1.phase, ExitCooldownPhase::Counting);
    assert_eq!(
        v_count1.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );
    assert!(!v_count1.can_stop);
    assert!(!v_count1.show_extend);
    assert!(v_count1.announcement.is_some());
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_count1.phase.state_key(),
        false
    ));

    let v_count2 = describe_exit_cooldown(until, 100.50, true);
    assert_eq!(v_count2.phase, ExitCooldownPhase::Counting);
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_count2.phase.state_key(),
        false
    ));

    // Ready state: announces once at Medium priority with grace countdown and Extend button.
    let v_ready1 = describe_exit_cooldown(until, until + 15.0, true);
    assert_eq!(v_ready1.phase, ExitCooldownPhase::Ready);
    assert_eq!(
        v_ready1.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );
    assert!(v_ready1.can_stop);
    assert!(v_ready1.show_extend);
    assert!(v_ready1.detail.contains("45s"));
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_ready1.phase.state_key(),
        false
    ));
    let v_ready2 = describe_exit_cooldown(until, until + 15.25, true);
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_ready2.phase.state_key(),
        false
    ));

    // Warning state (<= 15s remaining): announces once at High priority.
    let v_warn = describe_exit_cooldown(until, until + EXIT_COOLDOWN_GRACE - 10.0, true);
    assert_eq!(v_warn.phase, ExitCooldownPhase::Warning);
    assert_eq!(v_warn.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(v_warn.can_stop);
    assert!(v_warn.show_extend);
    assert!(v_warn.detail.contains("10s"));
    assert!(announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_warn.phase.state_key(), false));
    assert!(!announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_warn.phase.state_key(), false));

    // Expired state (past grace or reset to 0.0 after cooldown started): High priority, hides Extend, disables Stop.
    let v_exp = describe_exit_cooldown(0.0, until + EXIT_COOLDOWN_GRACE + 1.0, true);
    assert_eq!(v_exp.phase, ExitCooldownPhase::Expired);
    assert_eq!(v_exp.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(!v_exp.can_stop);
    assert!(!v_exp.show_extend);
    assert!(announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_exp.phase.state_key(), false));
    assert!(!announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_exp.phase.state_key(), false));
}
