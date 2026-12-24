//! Fallback Do Not Disturb backend for platforms without native support yet.

use std::rc::Rc;

use crate::platform::dnd_model::{DndStatus, UNSUPPORTED_DND_DETAIL};

pub struct SystemDnd {
    status: DndStatus,
}

impl SystemDnd {
    pub fn start(_app: &adw::Application, on_status: impl Fn(DndStatus) + 'static) -> Rc<Self> {
        let status = DndStatus::unsupported(UNSUPPORTED_DND_DETAIL);
        on_status(status.clone());
        Rc::new(Self { status })
    }

    pub fn set_desired(&self, _desired: bool) {}

    pub fn status(&self) -> DndStatus {
        self.status.clone()
    }
}
