use super::*;
use crate::util::tests::{Find, assert_accessible_label, run_on_gtk_thread};
use crate::util::{hbox, vbox};
use gtk::AccessibleRole;
use gtk::pango::WrapMode;

#[test]
fn semantic_widget_helpers_expose_expected_roles() {
    run_on_gtk_thread(|| {
        // heading_label
        let heading = heading_label("Focus time, last 14 days", 2, "heading");
        assert_eq!(heading.accessible_role(), AccessibleRole::Heading);
        assert_eq!(heading.label().as_str(), "Focus time, last 14 days");
        assert!(heading.has_css_class("heading"));

        let tile = StatTile::new("WEBSITES BLOCKED (7D)");
        assert_eq!(tile.widget.accessible_role(), AccessibleRole::Group);
        assert_eq!(tile.title.label(), "WEBSITES BLOCKED (7D)");
        for (part, class) in [
            (tile.widget.upcast_ref::<gtk::Widget>(), "stat-tile"),
            (tile.title.upcast_ref(), "stat-label"),
            (tile.value.upcast_ref(), "stat-value"),
            (tile.subtitle.upcast_ref(), "caption"),
            (tile.subtitle.upcast_ref(), "muted-text"),
        ] {
            assert!(part.has_css_class(class), "{class}");
        }
        for label in [&tile.title, &tile.value, &tile.subtitle] {
            assert!(label.wraps());
            assert_eq!(label.wrap_mode(), WrapMode::WordChar);
        }
        for text in [None, Some("10m+ daily focus"), None] {
            tile.set_subtitle(text);
            assert_eq!(tile.subtitle.get_visible(), text.is_some());
            assert_eq!(tile.subtitle.label(), text.unwrap_or_default());
            for part in widgets![tile.widget, tile.value] {
                assert!(part.relates(gtk::AccessibleRelation::LabelledBy));
                assert_eq!(
                    part.relates(gtk::AccessibleRelation::DescribedBy),
                    text.is_some()
                );
            }
        }

        // label_container
        let card = vbox(12).build();
        label_container(&card, AccessibleRole::Group, &heading);
        assert_eq!(card.accessible_role(), AccessibleRole::Group);

        // labeled_pill
        let count_pill = labeled_pill("5", "", "Blocked 5 times");
        assert_eq!(count_pill.label().as_str(), "5");
        assert!(count_pill.has_css_class("pill-label"));

        // navigation_landmark preserves inner ListBox role
        let list = gtk::ListBox::new();
        let nav = navigation_landmark(&list, "Primary navigation");
        assert_eq!(nav.accessible_role(), AccessibleRole::Navigation);
        assert_eq!(list.accessible_role(), AccessibleRole::List);

        // status_region
        let status = status_region(10, "Service status");
        assert_eq!(status.accessible_role(), AccessibleRole::Status);
        assert_eq!(status.spacing(), 10);

        // radio_group (with adw::ActionRow) and radio_toggle
        let color_row = adw::ActionRow::builder().title("Color").build();
        let group = radio_group(4, &color_row);
        assert_eq!(
            group
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>()
                .accessible_role(),
            AccessibleRole::RadioGroup
        );
        assert_eq!(group.child_spacing(), 4);
        assert_eq!(group.line_spacing(), 4);

        let swatch = hbox(0).build();
        let radio = radio_toggle(&swatch, "blue");
        assert_eq!(radio.accessible_role(), AccessibleRole::Radio);
        assert_eq!(radio.tooltip_text().as_deref(), Some("blue"));
        assert_accessible_label(&radio, "blue");
        crate::util::tests::assert_checked_state(&radio, gtk::AccessibleTristate::False);
    });
}

#[test]
fn consolidated_a11y_wrappers_apply_roles_properties_relations_and_states() {
    run_on_gtk_thread(|| {
        let chart = drawing_area(AccessibleRole::Img);
        assert_eq!(chart.accessible_role(), AccessibleRole::Img);
        assert!(chart.is_focusable());

        let heading = gtk::Label::new(Some("Focus chart"));
        let desc = gtk::Label::new(Some("14-day summary"));
        let details = gtk::Expander::new(Some("Daily focus data"));

        set_label(&chart, "Focus chart");
        set_description(&chart, "No focus time recorded");
        set_labelled_by(&chart, &[heading.upcast_ref()]);
        set_described_by(&chart, &[desc.upcast_ref()]);
        set_details(&chart, &[details.upcast_ref()]);

        let ring = drawing_area(AccessibleRole::ProgressBar);
        assert_eq!(ring.accessible_role(), AccessibleRole::ProgressBar);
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
    run_on_gtk_thread(|| {
        let swatch1 = hbox(0).build();
        let swatch2 = hbox(0).build();
        let radio1 = radio_toggle(&swatch1, "Color: blue");
        let radio2 = radio_toggle(&swatch2, "Color: green");
        radio2.set_group(Some(&radio1));

        assert_accessible_label(&radio1, "Color: blue");
        assert_accessible_label(&radio2, "Color: green");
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
