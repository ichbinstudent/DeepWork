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
    });
}
