use super::super::tests::{assert_accessible_label, run_on_gtk_thread};
use super::*;

#[test]
fn accessibility_helpers_expose_roles_icons_and_labels() {
    run_on_gtk_thread(|| {
        // WrapToggleGroup exposes AccessibleRole::Group
        let toggles = WrapToggleGroup::new(&[(15, "15 min"), (30, "30 min")]);
        assert_eq!(
            toggles
                .widget
                .upcast_ref::<gtk::Widget>()
                .upcast_ref::<gtk::Accessible>()
                .accessible_role(),
            gtk::AccessibleRole::Group
        );
        crate::a11y::set_label(
            toggles.widget.upcast_ref::<gtk::Widget>(),
            "Duration presets",
        );
        assert_accessible_label(&toggles.widget, "Duration presets");

        // decorative_image sets Presentation role and keeps it when icon name updates
        let dynamic_icon = decorative_image();
        assert_eq!(
            dynamic_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );
        dynamic_icon.set_icon_name(Some("security-high-symbolic"));
        assert_eq!(
            dynamic_icon.icon_name().as_deref(),
            Some("security-high-symbolic")
        );
        assert_eq!(
            dynamic_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // decorative_gicon falls back to icon name when None
        let fallback = decorative_gicon(None, "application-x-executable-symbolic", 32);
        assert_eq!(
            fallback.icon_name().as_deref(),
            Some("application-x-executable-symbolic")
        );
        assert_eq!(fallback.pixel_size(), 32);
        assert_eq!(
            fallback.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // decorative_gicon uses provided gio::Icon when Some
        let themed: gtk::gio::Icon =
            gtk::gio::ThemedIcon::new("utilities-terminal-symbolic").upcast();
        let with_icon = decorative_gicon(Some(&themed), "application-x-executable-symbolic", 24);
        assert!(with_icon.gicon().is_some());
        assert_eq!(with_icon.pixel_size(), 24);
        assert_eq!(
            with_icon.accessible_role(),
            gtk::AccessibleRole::Presentation
        );

        // text_button_labeled keeps visible label and CSS classes while setting accessible name
        let end_break = text_button_labeled("End Break", &["flat"], "End break for Work");
        assert_eq!(end_break.label().as_deref(), Some("End Break"));
        assert!(end_break.has_css_class("flat"));
        assert_accessible_label(&end_break, "End break for Work");

        let stop = text_button_labeled("Stop", &["flat", "error"], "Stop Work");
        assert_eq!(stop.label().as_deref(), Some("Stop"));
        assert!(stop.has_css_class("flat"));
        assert!(stop.has_css_class("error"));
        assert_accessible_label(&stop, "Stop Work");

        let start = text_button_labeled("Start", &[], "Start Work");
        assert_eq!(start.label().as_deref(), Some("Start"));
        assert_accessible_label(&start, "Start Work");
    });
}
