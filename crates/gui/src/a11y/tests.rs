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

        // unlock cooldown status region
        let unlock_box = crate::dialogs::unlock_cooldown_status_box();
        assert_eq!(unlock_box.accessible_role(), gtk::AccessibleRole::Status);
        assert_eq!(unlock_box.orientation(), gtk::Orientation::Vertical);
        assert_eq!(unlock_box.halign(), gtk::Align::Center);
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
        crate::util::tests::assert_accessible_value_text(&ring, "25m remaining");

        set_value_text(&ring, "10m remaining");
        crate::util::tests::assert_accessible_value_text(&ring, "10m remaining");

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
    assert!(!v_start.show_restart);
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
    assert!(!v_count1.show_restart);
    assert!(v_count1.announcement.is_some());
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_count1.phase.state_key(),
        false
    ));

    let v_count2 = describe_exit_cooldown(until, 100.50, true);
    assert_eq!(v_count2.phase, ExitCooldownPhase::Counting);
    assert!(!v_count2.show_restart);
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
    assert!(!v_ready1.show_restart);
    assert!(v_ready1.detail.contains("45s"));
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_ready1.phase.state_key(),
        false
    ));
    let v_ready2 = describe_exit_cooldown(until, until + 15.25, true);
    assert!(!v_ready2.show_restart);
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_ready2.phase.state_key(),
        false
    ));

    // Still Ready just above the 20s WCAG 2.2 SC 2.2.1 warning threshold.
    let v_ready_above = describe_exit_cooldown(until, until + EXIT_COOLDOWN_GRACE - 20.1, true);
    assert_eq!(v_ready_above.phase, ExitCooldownPhase::Ready);
    assert!(!v_ready_above.show_restart);
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_ready_above.phase.state_key(),
        false
    ));

    // Warning state (<= 20s remaining): announces once at High priority.
    let v_warn = describe_exit_cooldown(until, until + EXIT_COOLDOWN_GRACE - 20.0, true);
    assert_eq!(v_warn.phase, ExitCooldownPhase::Warning);
    assert_eq!(v_warn.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(v_warn.can_stop);
    assert!(v_warn.show_extend);
    assert!(!v_warn.show_restart);
    assert!(v_warn.detail.contains("20s"));
    assert!(announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_warn.phase.state_key(), false));
    assert!(!announcer.check_change(EXIT_COOLDOWN_ANNOUNCE_KEY, v_warn.phase.state_key(), false));

    // Expired state (past grace window while until is still non-zero): High priority,
    // hides Extend, disables Stop, shows Restart Cooldown, and announces recovery once.
    let v_exp_grace = describe_exit_cooldown(until, until + EXIT_COOLDOWN_GRACE + 1.0, true);
    assert_eq!(v_exp_grace.phase, ExitCooldownPhase::Expired);
    assert_eq!(
        v_exp_grace.priority,
        gtk::AccessibleAnnouncementPriority::High
    );
    assert!(!v_exp_grace.can_stop);
    assert!(!v_exp_grace.show_extend);
    assert!(v_exp_grace.show_restart);
    assert!(v_exp_grace.detail.contains("Restart Cooldown"));
    assert!(v_exp_grace.detail.contains("Keep Running"));
    assert!(
        v_exp_grace
            .announcement
            .as_deref()
            .is_some_and(|a| a.contains("Restart Cooldown") && a.contains("Keep Running"))
    );
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_exp_grace.phase.state_key(),
        false
    ));

    // Expired state (cleared to 0.0 after cooldown started): same view, stays silent on repeat ticks.
    let v_exp_cleared = describe_exit_cooldown(0.0, until + EXIT_COOLDOWN_GRACE + 2.0, true);
    assert_eq!(v_exp_cleared.phase, ExitCooldownPhase::Expired);
    assert_eq!(
        v_exp_cleared.priority,
        gtk::AccessibleAnnouncementPriority::High
    );
    assert!(!v_exp_cleared.can_stop);
    assert!(!v_exp_cleared.show_extend);
    assert!(v_exp_cleared.show_restart);
    assert!(v_exp_cleared.detail.contains("Restart Cooldown"));
    assert!(v_exp_cleared.detail.contains("Keep Running"));
    assert!(
        v_exp_cleared
            .announcement
            .as_deref()
            .is_some_and(|a| a.contains("Restart Cooldown") && a.contains("Keep Running"))
    );
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_exp_cleared.phase.state_key(),
        false
    ));

    // Restarting transitions Expired -> Counting: hides Restart Cooldown and announces once.
    let restarted_until = until + EXIT_COOLDOWN_GRACE + 32.0;
    let v_restarted =
        describe_exit_cooldown(restarted_until, until + EXIT_COOLDOWN_GRACE + 2.5, true);
    assert_eq!(v_restarted.phase, ExitCooldownPhase::Counting);
    assert!(!v_restarted.can_stop);
    assert!(!v_restarted.show_extend);
    assert!(!v_restarted.show_restart);
    assert!(announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_restarted.phase.state_key(),
        false
    ));
    assert!(!announcer.check_change(
        EXIT_COOLDOWN_ANNOUNCE_KEY,
        v_restarted.phase.state_key(),
        false
    ));
}

#[test]
fn undo_grace_phase_transitions_announce_once_per_state() {
    use crate::announce::Announcer;
    use crate::dialogs::{UNDO_GRACE_ANNOUNCE_KEY, UndoGracePhase, describe_undo_grace};
    use deepwork_core::model::LockKind;

    let mut announcer = Announcer::new();
    let until = 1_800_000_060.0;

    // Active (> 20s remaining): initial observation records state without a startup burst.
    let v_active1 = describe_undo_grace(until, until - 45.0, LockKind::Strict);
    assert_eq!(v_active1.phase, UndoGracePhase::Active);
    assert_eq!(
        v_active1.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );
    assert!(v_active1.can_undo);
    assert!(!announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_active1.phase.state_key(), false));

    // Still Active at 20.1s remaining; repeated ticks stay silent.
    let v_active2 = describe_undo_grace(until, until - 20.1, LockKind::Strict);
    assert_eq!(v_active2.phase, UndoGracePhase::Active);
    assert!(!announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_active2.phase.state_key(), false));

    // Warning at exactly 20.0s remaining: announces once at High priority.
    let v_warn1 = describe_undo_grace(until, until - 20.0, LockKind::Strict);
    assert_eq!(v_warn1.phase, UndoGracePhase::Warning);
    assert_eq!(v_warn1.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(v_warn1.can_undo);
    assert!(announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_warn1.phase.state_key(), false));

    let v_warn2 = describe_undo_grace(until, until - 10.0, LockKind::Strict);
    assert_eq!(v_warn2.phase, UndoGracePhase::Warning);
    assert!(!announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_warn2.phase.state_key(), false));

    // Expired: announces once at High priority and disables Undo.
    let v_exp = describe_undo_grace(until, until, LockKind::Strict);
    assert_eq!(v_exp.phase, UndoGracePhase::Expired);
    assert_eq!(v_exp.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(!v_exp.can_undo);
    assert!(announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_exp.phase.state_key(), false));
    assert!(!announcer.check_change(UNDO_GRACE_ANNOUNCE_KEY, v_exp.phase.state_key(), false));
}

#[test]
fn unlock_cooldown_phase_transitions_announce_once_and_clear_on_close() {
    use crate::announce::Announcer;
    use crate::dialogs::{
        UNLOCK_COOLDOWN_ANNOUNCE_KEY, UNLOCK_COOLDOWN_WARNING_SECONDS, UnlockCooldownPhase,
        describe_unlock_cooldown,
    };
    use deepwork_core::model::{BlockConfig, COOLDOWN_CLAIM_WINDOW, LockKind};
    use deepwork_core::protocol::{BlockStatus, UnlockScope};

    let mut block = BlockStatus {
        id: "b1".into(),
        config: BlockConfig {
            name: "Social Media".into(),
            lock: LockKind::Cooldown,
            cooldown_minutes: 5,
            ..Default::default()
        },
        active: true,
        session_locked: true,
        ..Default::default()
    };

    let mut announcer = Announcer::new();
    announcer.record(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        UnlockCooldownPhase::Idle.state_key(),
    );

    // Idle stays silent.
    let t0 = 1_800_000_000.0;
    let v_idle = describe_unlock_cooldown(&block, UnlockScope::Session, t0, false);
    assert_eq!(v_idle.phase, UnlockCooldownPhase::Idle);
    assert!(v_idle.announcement.is_none());
    assert_eq!(v_idle.primary_label, Some("Start Cooldown"));
    assert!(!v_idle.show_extend);
    assert!(!v_idle.show_cancel);
    assert!(!announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_idle.phase.state_key(),
        false
    ));

    // Counting: Medium priority, announced once across repeated 1-second ticks.
    block.cooldown_unlock_at = t0 + 300.0;
    let v_count1 = describe_unlock_cooldown(&block, UnlockScope::Session, t0 + 1.0, false);
    assert_eq!(v_count1.phase, UnlockCooldownPhase::Counting);
    assert_eq!(
        v_count1.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );
    assert!(v_count1.primary_label.is_none());
    assert!(!v_count1.show_extend);
    assert!(v_count1.show_cancel);
    assert!(v_count1.announcement.is_some());
    assert!(announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_count1.phase.state_key(),
        false
    ));
    let v_count2 = describe_unlock_cooldown(&block, UnlockScope::Session, t0 + 2.0, false);
    assert_eq!(v_count2.phase, UnlockCooldownPhase::Counting);
    assert!(!announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_count2.phase.state_key(),
        false
    ));

    // Crossing cooldown_unlock_at before the daemon updates cooldown_claim_until
    // transitions directly to ClaimReady with no Idle flash.
    let unlock_at = block.cooldown_unlock_at;
    assert_eq!(block.cooldown_claim_until, 0.0);
    let v_zero = describe_unlock_cooldown(&block, UnlockScope::Session, unlock_at, false);
    assert_eq!(v_zero.phase, UnlockCooldownPhase::ClaimReady);
    assert_eq!(
        v_zero.primary_label,
        Some(UnlockScope::Session.confirm_action_label())
    );
    assert!(v_zero.show_cancel);

    // ClaimReady: Medium priority, shows Unlock + Extend 5 min + Cancel when extendable.
    block.cooldown_claim_until = unlock_at + COOLDOWN_CLAIM_WINDOW;
    block.cooldown_can_extend = true;
    let v_ready1 = describe_unlock_cooldown(&block, UnlockScope::Session, unlock_at + 1.0, true);
    assert_eq!(v_ready1.phase, UnlockCooldownPhase::ClaimReady);
    assert_eq!(
        v_ready1.priority,
        gtk::AccessibleAnnouncementPriority::Medium
    );
    assert!(v_ready1.primary_label.is_some());
    assert!(v_ready1.show_extend);
    assert!(v_ready1.show_cancel);
    assert!(
        v_ready1
            .announcement
            .as_deref()
            .is_some_and(|a| a.contains("extend by 5 minutes"))
    );
    assert!(announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_ready1.phase.state_key(),
        false
    ));
    let v_ready_above = describe_unlock_cooldown(
        &block,
        UnlockScope::Session,
        block.cooldown_claim_until - UNLOCK_COOLDOWN_WARNING_SECONDS - 0.5,
        true,
    );
    assert_eq!(v_ready_above.phase, UnlockCooldownPhase::ClaimReady);
    assert!(!announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_ready_above.phase.state_key(),
        false
    ));

    // ClaimWarning: High priority at <= UNLOCK_COOLDOWN_WARNING_SECONDS, announced once.
    let v_warn1 = describe_unlock_cooldown(
        &block,
        UnlockScope::Session,
        block.cooldown_claim_until - UNLOCK_COOLDOWN_WARNING_SECONDS,
        true,
    );
    assert_eq!(v_warn1.phase, UnlockCooldownPhase::ClaimWarning);
    assert_eq!(v_warn1.priority, gtk::AccessibleAnnouncementPriority::High);
    assert!(v_warn1.show_extend);
    assert!(
        v_warn1
            .announcement
            .as_deref()
            .is_some_and(|a| a.contains("Extend 5 min"))
    );
    assert!(announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_warn1.phase.state_key(),
        false
    ));
    let v_warn2 = describe_unlock_cooldown(
        &block,
        UnlockScope::Session,
        block.cooldown_claim_until - 10.0,
        true,
    );
    assert_eq!(v_warn2.phase, UnlockCooldownPhase::ClaimWarning);
    assert!(!announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        v_warn2.phase.state_key(),
        false
    ));

    // Once the extension budget is exhausted (cooldown_can_extend = false),
    // hide Extend 5 min and omit extend prompts from announcements in both phases.
    block.cooldown_can_extend = false;
    let v_ready_capped =
        describe_unlock_cooldown(&block, UnlockScope::Session, unlock_at + 1.0, true);
    assert_eq!(v_ready_capped.phase, UnlockCooldownPhase::ClaimReady);
    assert!(v_ready_capped.primary_label.is_some());
    assert!(!v_ready_capped.show_extend);
    assert!(v_ready_capped.show_cancel);
    assert!(
        v_ready_capped
            .announcement
            .as_deref()
            .is_some_and(|a| !a.contains("extend") && !a.contains("Extend"))
    );

    let v_warn_capped = describe_unlock_cooldown(
        &block,
        UnlockScope::Session,
        block.cooldown_claim_until - UNLOCK_COOLDOWN_WARNING_SECONDS,
        true,
    );
    assert_eq!(v_warn_capped.phase, UnlockCooldownPhase::ClaimWarning);
    assert!(v_warn_capped.primary_label.is_some());
    assert!(!v_warn_capped.show_extend);
    assert!(v_warn_capped.show_cancel);
    assert!(
        v_warn_capped
            .announcement
            .as_deref()
            .is_some_and(|a| !a.contains("extend") && !a.contains("Extend"))
    );

    // Expired: High priority, hides Extend and Cancel, restores Start Cooldown.
    let after_exp = block.cooldown_claim_until + 1.0;
    block.cooldown_unlock_at = 0.0;
    block.cooldown_claim_until = 0.0;
    block.cooldown_can_extend = false;
    let v_exp = describe_unlock_cooldown(&block, UnlockScope::Session, after_exp, true);
    assert_eq!(v_exp.phase, UnlockCooldownPhase::Expired);
    assert_eq!(v_exp.priority, gtk::AccessibleAnnouncementPriority::High);
    assert_eq!(v_exp.primary_label, Some("Start Cooldown"));
    assert!(!v_exp.show_extend);
    assert!(!v_exp.show_cancel);
    assert!(v_exp.announcement.is_some());
    assert!(announcer.check_change(UNLOCK_COOLDOWN_ANNOUNCE_KEY, v_exp.phase.state_key(), false));
    assert!(!announcer.check_change(UNLOCK_COOLDOWN_ANNOUNCE_KEY, v_exp.phase.state_key(), false));

    // Closing the dialog clears announcement state so reopening can announce fresh transitions.
    assert!(announcer.has_key(UNLOCK_COOLDOWN_ANNOUNCE_KEY));
    announcer.clear(UNLOCK_COOLDOWN_ANNOUNCE_KEY);
    assert!(!announcer.has_key(UNLOCK_COOLDOWN_ANNOUNCE_KEY));
    announcer.record(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        UnlockCooldownPhase::Idle.state_key(),
    );
    assert!(announcer.check_change(
        UNLOCK_COOLDOWN_ANNOUNCE_KEY,
        UnlockCooldownPhase::Counting.state_key(),
        false
    ));
}
