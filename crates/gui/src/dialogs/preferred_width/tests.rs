use super::*;
use crate::util::tests::run_on_gtk_thread;

#[test]
fn asks_for_the_preferred_width_and_follows_the_height() {
    run_on_gtk_thread(|| {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let first = gtk::Box::builder().height_request(40).build();
        content.append(&first);
        let bin = with_preferred_width(&content, 420);

        let (min, natural, _, _) = bin.measure(gtk::Orientation::Horizontal, -1);
        assert_eq!((min, natural), (0, 420));
        let (_, height, _, _) = bin.measure(gtk::Orientation::Vertical, 420);
        assert_eq!(height, 40);

        // An error or a loaded challenge appears later.
        content.append(&gtk::Box::builder().height_request(60).build());
        let (_, height, _, _) = bin.measure(gtk::Orientation::Vertical, 420);
        assert_eq!(height, 100);

        // Content that needs more than the preferred width gets it.
        first.set_width_request(500);
        let (min, natural, _, _) = bin.measure(gtk::Orientation::Horizontal, -1);
        assert_eq!((min, natural), (500, 500));
    });
}
