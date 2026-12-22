//! Searchable, paginated Session History section with inline note editing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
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
                            sec.ctx.toast(&msg);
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

        let top = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        let info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();

        let display_name = if rec.block_name.trim().is_empty() {
            rec.block_id.as_str()
        } else {
            rec.block_name.as_str()
        };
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

        let edit_btn = gtk::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(if rec.note.is_empty() {
                "Add note"
            } else {
                "Edit note"
            })
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        a11y::set_label(
            &edit_btn,
            &format!(
                "{} for {display_name}",
                if rec.note.is_empty() {
                    "Add note"
                } else {
                    "Edit note"
                }
            ),
        );
        top.append(&edit_btn);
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
        outer.append(&editor_box);

        let saving = Rc::new(Cell::new(false));
        let current_note = Rc::new(RefCell::new(rec.note.clone()));

        {
            let editor_box = editor_box.clone();
            let entry = entry.clone();
            let current_note = current_note.clone();
            edit_btn.connect_clicked(move |_| {
                let show = !editor_box.is_visible();
                if show {
                    entry.set_text(&current_note.borrow());
                    editor_box.set_visible(true);
                    entry.grab_focus();
                } else {
                    editor_box.set_visible(false);
                }
            });
        }

        {
            let editor_box = editor_box.clone();
            let entry = entry.clone();
            let current_note = current_note.clone();
            cancel_btn.connect_clicked(move |_| {
                entry.set_text(&current_note.borrow());
                editor_box.set_visible(false);
            });
        }

        let do_save = {
            let ctx = self.ctx.clone();
            let state = self.state.clone();
            let session_id = rec.id.clone();
            let entry = entry.clone();
            let save_btn = save_btn.clone();
            let cancel_btn = cancel_btn.clone();
            let editor_box = editor_box.clone();
            let note_label = note_label.clone();
            let edit_btn = edit_btn.clone();
            let current_note = current_note.clone();
            let saving = saving.clone();
            Rc::new(move || {
                if saving.get() {
                    return;
                }
                let new_note = entry.text().trim().to_string();
                saving.set(true);
                entry.set_sensitive(false);
                save_btn.set_sensitive(false);
                cancel_btn.set_sensitive(false);

                let ctx2 = ctx.clone();
                let state2 = state.clone();
                let sid = session_id.clone();
                let entry2 = entry.clone();
                let save_btn2 = save_btn.clone();
                let cancel_btn2 = cancel_btn.clone();
                let editor_box2 = editor_box.clone();
                let note_label2 = note_label.clone();
                let edit_btn2 = edit_btn.clone();
                let current_note2 = current_note.clone();
                let saving2 = saving.clone();
                let note_for_cb = new_note.clone();
                ctx.store
                    .update_session_note(session_id.clone(), new_note, move |res| {
                        saving2.set(false);
                        entry2.set_sensitive(true);
                        save_btn2.set_sensitive(true);
                        cancel_btn2.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                *current_note2.borrow_mut() = note_for_cb.clone();
                                if let Some(s) = state2
                                    .borrow_mut()
                                    .sessions
                                    .iter_mut()
                                    .find(|s| s.id == sid)
                                {
                                    s.note = note_for_cb.clone();
                                }
                                note_label2.set_label(&note_for_cb);
                                note_label2.set_visible(!note_for_cb.is_empty());
                                edit_btn2.set_tooltip_text(Some(if note_for_cb.is_empty() {
                                    "Add note"
                                } else {
                                    "Edit note"
                                }));
                                editor_box2.set_visible(false);
                                ctx2.announce(
                                    "Session note saved.",
                                    gtk::AccessibleAnnouncementPriority::Medium,
                                );
                            }
                            Err(e) => {
                                let msg = format!(
                                    "Couldn't save session note. {}",
                                    crate::util::log_and_format_client_error(&e)
                                );
                                ctx2.toast(&msg);
                                ctx2.announce(&msg, gtk::AccessibleAnnouncementPriority::High);
                            }
                        }
                    });
            })
        };

        {
            let do_save = do_save.clone();
            save_btn.connect_clicked(move |_| do_save());
        }
        entry.connect_activate(move |_| do_save());

        row.set_child(Some(&outer));
        row
    }
}
