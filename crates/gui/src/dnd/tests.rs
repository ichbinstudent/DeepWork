use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::platform::dnd_model::DndBackendKind;

#[test]
fn controller_notifies_subscribers_on_status_change() {
    let ctrl = DndController::new();
    let seen: Rc<RefCell<Vec<DndStatus>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let seen = seen.clone();
        ctrl.subscribe(move |status| {
            seen.borrow_mut().push(status.clone());
        });
    }

    let next = DndStatus {
        backend: DndBackendKind::Gnome,
        available: true,
        active: true,
        detail: None,
        is_error: false,
    };
    ctrl.on_status_changed(next.clone());

    assert_eq!(ctrl.status(), next);
    assert_eq!(seen.borrow().as_slice(), &[next]);
}
