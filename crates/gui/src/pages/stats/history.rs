//! Searchable, paginated Session History section with inline note editing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::model::format_local_timestamp;
use deepwork_core::protocol::{MAX_SESSION_NOTE_CHARS, SessionRecord, SessionTrigger};

use crate::a11y;
use crate::util::{plural, short_duration};
use crate::window::Ctx;

const PAGE_SIZE: u32 = 25;

pub(crate) fn format_trigger_label(trigger: SessionTrigger) -> &'static str {
    match trigger {
        SessionTrigger::Manual => "Manual",
        SessionTrigger::Scheduled => "Scheduled",
        SessionTrigger::UsageLimit => "Usage limit",
        SessionTrigger::Freeze => "Freeze",
        SessionTrigger::Unknown => "Other",
    }
}

pub(crate) fn format_session_time(start_ts: f64, end_ts: Option<f64>) -> String {
    let start_str = format_local_timestamp(start_ts, "%b %-d, %H:%M");
    let start_str = if start_str.is_empty() {
        "Unknown".to_string()
    } else {
        start_str
    };
    match end_ts {
        Some(end) => {
            let end_str = format_local_timestamp(end, "%H:%M");
            if end_str.is_empty() {
                start_str
            } else {
                format!("{start_str}–{end_str}")
            }
        }
        None => format!("{start_str} · Active"),
    }
}

#[derive(Debug, Clone, Default)]
struct HistoryFilter {
    block_id: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    query: Option<String>,
}

struct HistoryState {
    filter: HistoryFilter,
    sessions: Vec<SessionRecord>,
    total: usize,
    has_more: bool,
    request_gen: u64,
    loading: bool,
}

type SessionsLoadedCallback = Rc<RefCell<Option<Box<dyn Fn(&[SessionRecord])>>>>;

#[derive(Clone)]
pub(super) struct SessionHistorySection {
    ctx: Rc<Ctx>,
    group: adw::PreferencesGroup,
    list: gtk::ListBox,
    empty_label: gtk::Label,
    load_more: gtk::Button,
    state: Rc<RefCell<HistoryState>>,
    search_timer: Rc<RefCell<Option<gtk::glib::SourceId>>>,
    on_sessions_loaded: SessionsLoadedCallback,
}

impl SessionHistorySection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Session history")
            .description("Focus sessions with inline notes")
            .build();

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search sessions by block or note…")
            .margin_bottom(8)
            .build();
        a11y::set_label(&search, "Search session history");
        group.add(&search);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.add_css_class("boxed-list");
        a11y::set_label(&list, "Session history");
        group.add(&list);

        let empty_label = gtk::Label::builder()
            .label("No sessions match the current filter.")
            .xalign(0.0)
            .margin_top(6)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["muted-text"])
            .visible(false)
            .build();
        group.add(&empty_label);

        let load_more = gtk::Button::builder()
            .label("Load more")
            .halign(gtk::Align::Center)
            .margin_top(10)
            .visible(false)
            .build();
        group.add(&load_more);

        let section = Self {
            ctx: ctx.clone(),
            group,
            list,
            empty_label,
            load_more: load_more.clone(),
            state: Rc::new(RefCell::new(HistoryState {
                filter: HistoryFilter::default(),
                sessions: Vec::new(),
                total: 0,
                has_more: false,
                request_gen: 0,
                loading: false,
            })),
            search_timer: Rc::new(RefCell::new(None)),
            on_sessions_loaded: Rc::new(RefCell::new(None)),
        };

        {
            let sec = section.clone();
            search.connect_search_changed(move |entry| {
                let text = entry.text().trim().to_string();
                let query = (!text.is_empty()).then_some(text);
                if let Some(id) = sec.search_timer.borrow_mut().take() {
                    id.remove();
                }
                let sec2 = sec.clone();
                let id = gtk::glib::timeout_add_local_once(
                    std::time::Duration::from_millis(200),
                    move || {
                        sec2.search_timer.borrow_mut().take();
                        let filter = {
                            let mut st = sec2.state.borrow_mut();
                            st.filter.query = query;
                            st.filter.clone()
                        };
                        sec2.fetch_page(filter, false);
                    },
                );
                *sec.search_timer.borrow_mut() = Some(id);
            });
        }

        {
            let sec = section.clone();
            load_more.connect_clicked(move |_| {
                let filter = sec.state.borrow().filter.clone();
                sec.fetch_page(filter, true);
            });
        }

        section
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    /// Register a callback invoked whenever session records are loaded, so the
    /// parent page can discover deleted block names from historical sessions.
    pub(super) fn set_on_loaded(&self, cb: impl Fn(&[SessionRecord]) + 'static) {
        *self.on_sessions_loaded.borrow_mut() = Some(Box::new(cb));
    }

    pub(super) fn reload(
        &self,
        block_id: Option<String>,
        start_date: Option<String>,
        end_date: Option<String>,
    ) {
        let filter = {
            let mut st = self.state.borrow_mut();
            st.filter.block_id = block_id;
            st.filter.start_date = start_date;
            st.filter.end_date = end_date;
            st.filter.clone()
        };
        self.fetch_page(filter, false);
    }

    fn fetch_page(&self, filter: HistoryFilter, append: bool) {
        let (req_gen, offset) = {
            let mut st = self.state.borrow_mut();
            if append && st.loading {
                return;
            }
            st.request_gen = st.request_gen.wrapping_add(1);
            st.loading = true;
            let offset = if append { st.sessions.len() as u32 } else { 0 };
            (st.request_gen, offset)
        };
        self.load_more.set_sensitive(false);

        let sec = self.clone();
        self.ctx.store.fetch_session_history(
            PAGE_SIZE,
            offset,
            filter.block_id,
            filter.start_date,
            filter.end_date,
            filter.query,
            move |res| {
                {
                    let mut st = sec.state.borrow_mut();
                    if st.request_gen != req_gen {
                        return;
                    }
                    st.loading = false;
                    match res {
                        Ok(page) => {
                            if append {
                                st.sessions.extend(page.sessions);
                            } else {
                                st.sessions = page.sessions;
                            }
                            st.total = page.total;
                            st.has_more = page.has_more;
                        }
                        Err(e) => {
                            let msg = format!(
                                "Couldn't load session history. {}",
                                crate::util::log_and_format_client_error(&e)
                            );
                            sec.ctx.toast_error(&msg);
                        }
                    }
                }
                sec.render();
                if let Some(cb) = sec.on_sessions_loaded.borrow().as_ref() {
                    cb(&sec.state.borrow().sessions);
                }
            },
        );
    }

    fn render(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let st = self.state.borrow();
        let empty = st.sessions.is_empty();
        self.list.set_visible(!empty);
        self.empty_label.set_visible(empty);
        self.load_more.set_visible(st.has_more);
        self.load_more.set_sensitive(true);
        if st.total > 0 {
            self.group.set_description(Some(&format!(
                "Showing {} of {} {}",
                st.sessions.len(),
                st.total,
                if st.total == 1 { "session" } else { "sessions" }
            )));
        } else {
            self.group
                .set_description(Some("Focus sessions with inline notes"));
        }

        for rec in &st.sessions {
            self.list.append(&self.build_row(rec));
        }
    }

    fn build_row(&self, rec: &SessionRecord) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .build();
        let outer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(14)
            .margin_end(14)
            .build();

        let display_name = if rec.block_name.trim().is_empty() {
            rec.block_id.as_str()
        } else {
            rec.block_name.as_str()
        };

        let (top, edit_btn) = build_row_header(rec, display_name);
        outer.append(&top);

        let note_label = gtk::Label::builder()
            .label(&rec.note)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["muted-text"])
            .visible(!rec.note.is_empty())
            .build();
        outer.append(&note_label);

        let (editor_box, entry, save_btn, cancel_btn) = build_note_editor(rec, display_name);
        outer.append(&editor_box);

        let controller = NoteEditorController {
            ctx: self.ctx.clone(),
            state: self.state.clone(),
            session_id: rec.id.clone(),
            entry,
            save_btn,
            cancel_btn,
            editor_box,
            note_label,
            edit_btn,
            current_note: Rc::new(RefCell::new(rec.note.clone())),
            saving: Rc::new(Cell::new(false)),
        };
        controller.wire();

        row.set_child(Some(&outer));
        row
    }
}

fn build_row_header(rec: &SessionRecord, display_name: &str) -> (gtk::Box, gtk::Button) {
    let top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();

    let title = gtk::Label::builder()
        .label(display_name)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["heading"])
        .build();
    let time_str = format_session_time(rec.start_ts, rec.end_ts);
    let dur_str = short_duration(rec.focus_seconds);
    let meta_text = if rec.blocked_count > 0 {
        format!(
            "{time_str} · {dur_str} · {} blocked",
            plural(rec.blocked_count as usize, "distraction", "distractions")
        )
    } else {
        format!("{time_str} · {dur_str}")
    };
    let meta = gtk::Label::builder()
        .label(&meta_text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["caption", "muted-text"])
        .build();
    info.append(&title);
    info.append(&meta);
    top.append(&info);

    let trigger_label = format_trigger_label(rec.trigger);
    let pill = a11y::labeled_pill(
        trigger_label,
        "",
        &format!("Session trigger: {trigger_label}"),
    );
    top.append(&pill);

    let action_label = if rec.note.is_empty() {
        "Add note"
    } else {
        "Edit note"
    };
    let edit_btn = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text(action_label)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    a11y::set_label(&edit_btn, &format!("{action_label} for {display_name}"));
    top.append(&edit_btn);

    (top, edit_btn)
}

fn build_note_editor(
    rec: &SessionRecord,
    display_name: &str,
) -> (gtk::Box, gtk::Entry, gtk::Button, gtk::Button) {
    // Inline note editor (hidden until the user clicks Edit/Add note).
    let editor_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .visible(false)
        .build();
    let entry = gtk::Entry::builder()
        .text(&rec.note)
        .placeholder_text("Add a note about this session…")
        .max_length(MAX_SESSION_NOTE_CHARS as i32)
        .hexpand(true)
        .build();
    a11y::set_label(&entry, &format!("Session note for {display_name}"));
    let save_btn = gtk::Button::builder()
        .label("Save")
        .css_classes(["suggested-action"])
        .build();
    let cancel_btn = gtk::Button::builder().label("Cancel").build();
    editor_box.append(&entry);
    editor_box.append(&save_btn);
    editor_box.append(&cancel_btn);

    (editor_box, entry, save_btn, cancel_btn)
}

#[derive(Clone)]
struct NoteEditorController {
    ctx: Rc<Ctx>,
    state: Rc<RefCell<HistoryState>>,
    session_id: String,
    entry: gtk::Entry,
    save_btn: gtk::Button,
    cancel_btn: gtk::Button,
    editor_box: gtk::Box,
    note_label: gtk::Label,
    edit_btn: gtk::Button,
    current_note: Rc<RefCell<String>>,
    saving: Rc<Cell<bool>>,
}

impl NoteEditorController {
    fn wire(&self) {
        {
            let ctrl = self.clone();
            self.edit_btn.connect_clicked(move |_| {
                let show = !ctrl.editor_box.is_visible();
                if show {
                    ctrl.entry.set_text(&ctrl.current_note.borrow());
                    ctrl.editor_box.set_visible(true);
                    ctrl.entry.grab_focus();
                } else {
                    ctrl.editor_box.set_visible(false);
                }
            });
        }
        {
            let ctrl = self.clone();
            self.cancel_btn.connect_clicked(move |_| {
                ctrl.entry.set_text(&ctrl.current_note.borrow());
                ctrl.editor_box.set_visible(false);
            });
        }
        {
            let ctrl = self.clone();
            self.save_btn.connect_clicked(move |_| ctrl.save());
        }
        {
            let ctrl = self.clone();
            self.entry.connect_activate(move |_| ctrl.save());
        }
    }

    fn save(&self) {
        if self.saving.get() {
            return;
        }
        let new_note = self.entry.text().trim().to_string();
        self.saving.set(true);
        self.entry.set_sensitive(false);
        self.save_btn.set_sensitive(false);
        self.cancel_btn.set_sensitive(false);

        let ctrl = self.clone();
        let note_for_cb = new_note.clone();
        self.ctx
            .store
            .update_session_note(self.session_id.clone(), new_note, move |res| {
                ctrl.apply_save_result(note_for_cb, res);
            });
    }

    fn apply_save_result(&self, new_note: String, res: Result<(), ClientError>) {
        self.saving.set(false);
        self.entry.set_sensitive(true);
        self.save_btn.set_sensitive(true);
        self.cancel_btn.set_sensitive(true);
        match res {
            Ok(()) => {
                *self.current_note.borrow_mut() = new_note.clone();
                if let Some(s) = self
                    .state
                    .borrow_mut()
                    .sessions
                    .iter_mut()
                    .find(|s| s.id == self.session_id)
                {
                    s.note = new_note.clone();
                }
                self.note_label.set_label(&new_note);
                self.note_label.set_visible(!new_note.is_empty());
                self.edit_btn.set_tooltip_text(Some(if new_note.is_empty() {
                    "Add note"
                } else {
                    "Edit note"
                }));
                self.editor_box.set_visible(false);
                self.ctx.announce(
                    "Session note saved.",
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            Err(e) => {
                let msg = format!(
                    "Couldn't save session note. {}",
                    crate::util::log_and_format_client_error(&e)
                );
                self.ctx.toast_error(&msg);
            }
        }
    }
}
