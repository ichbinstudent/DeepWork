//! A layout that asks for a preferred width, but accepts less.
//!
//! `adw::Dialog` measures its natural height only once, when it gets its child
//! (`content-width`/`content-height`), so a dialog whose content grows later
//! (a loaded challenge, an error message, another mode) would cut it off. With
//! `follows-content-size` it keeps up, but then ignores `content-width`; this
//! layout carries the width instead.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{Orientation, glib};

mod imp {
    use std::cell::Cell;

    use super::*;

    #[derive(Default)]
    pub struct PreferredWidth {
        pub width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PreferredWidth {
        const NAME: &'static str = "DwPreferredWidth";
        type Type = super::PreferredWidth;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for PreferredWidth {}

    impl LayoutManagerImpl for PreferredWidth {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(child) = widget.first_child() else {
                return (0, 0, -1, -1);
            };
            let (min, natural, _, _) = child.measure(orientation, for_size);
            if orientation == Orientation::Horizontal {
                (min, min.max(self.width.get()), -1, -1)
            } else {
                (min, natural, -1, -1)
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct PreferredWidth(ObjectSubclass<imp::PreferredWidth>)
        @extends gtk::LayoutManager;
}

/// Wrap `child` so it's `width` wide where there's room, and narrower where not.
pub(super) fn with_preferred_width(child: &impl IsA<gtk::Widget>, width: i32) -> adw::Bin {
    let layout: PreferredWidth = glib::Object::new();
    layout.imp().width.set(width);
    let bin = adw::Bin::builder().child(child).build();
    bin.set_layout_manager(Some(layout));
    bin
}

#[cfg(test)]
mod tests;
