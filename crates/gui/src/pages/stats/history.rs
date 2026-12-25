//! Searchable, paginated Session History section with inline note editing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::ClientError;
use deepwork_core::model::format_local_timestamp;
use deepwork_core::protocol::{MAX_SESSION_NOTE_CHARS, SessionRecord, SessionTrigger};

use crate::a11y;
use crate::util::{
    AsyncFocusGuard, focus_total, plural, rebuild_listbox, set_control_name, set_row_key,
    set_visible_with_fallback, wire_search_escape,
};
use crate::window::Ctx;

const PAGE_SIZE: u32 = 25;
const MAX_PAGE_LIMIT: usize = 200;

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

/// Focus time of one session. A session was there, so it's never "0m".
pub(crate) fn format_session_focus(secs: f64) -> String {
    if secs < 60.0 {
        "<1m".into()
    } else {
        focus_total(secs)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// Active unsaved note drafts keyed by session ID while an inline editor is open.
    open_note_drafts: HashMap<String, String>,
}

type SessionsLoadedCallback = Rc<RefCell<Option<Box<dyn Fn(&[SessionRecord])>>>>;

pub(crate) fn format_history_status_announcement(shown: usize, total: usize) -> String {
    if shown == 0 {
        "No sessions match the current filter.".to_string()
    } else {
        format!(
            "Showing {shown} of {total} {}",
            if total == 1 { "session" } else { "sessions" }
        )
    }
}

pub(crate) fn note_action_label(note: &str) -> &'static str {
    if note.is_empty() {
        "Add note"
    } else {
        "Edit note"
    }
}

pub(crate) fn format_note_button_a11y_label(note: &str, display_name: &str) -> String {
    format!("{} for {display_name}", note_action_label(note))
}

#[derive(Clone)]
pub(crate) struct SessionHistorySection {
    ctx: Rc<Ctx>,
    group: adw::PreferencesGroup,
    search: gtk::SearchEntry,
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
        wire_search_escape(&search, || {});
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
            search: search.clone(),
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
                open_note_drafts: HashMap::new(),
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

    /// Currently active search query from the Session History search box.
    pub(super) fn active_query(&self) -> Option<String> {
        let text = self.search.text();
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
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
        let (filter, target_count) = {
            let mut st = self.state.borrow_mut();
            let same_filter = st.filter.block_id == block_id
                && st.filter.start_date == start_date
                && st.filter.end_date == end_date;
            st.filter.block_id = block_id;
            st.filter.start_date = start_date;
            st.filter.end_date = end_date;
            let target_count = if same_filter {
                st.sessions.len().max(PAGE_SIZE as usize)
            } else {
                PAGE_SIZE as usize
            };
            (st.filter.clone(), target_count)
        };
        self.fetch_refresh(filter, target_count);
    }

    fn fetch_refresh(&self, filter: HistoryFilter, target_count: usize) {
        let req_gen = {
            let mut st = self.state.borrow_mut();
            st.request_gen = st.request_gen.wrapping_add(1);
            st.loading = true;
            st.request_gen
        };
        let load_more_focus = AsyncFocusGuard::capture(&self.load_more);
        self.load_more.set_sensitive(false);
        self.fetch_refresh_chunk(
            filter,
            req_gen,
            target_count.max(PAGE_SIZE as usize),
            Vec::new(),
            load_more_focus,
        );
    }

    fn fetch_refresh_chunk(
        &self,
        filter: HistoryFilter,
        req_gen: u64,
        target_count: usize,
        mut acc: Vec<SessionRecord>,
        load_more_focus: AsyncFocusGuard,
    ) {
        let offset = acc.len() as u32;
        let limit = (target_count.saturating_sub(acc.len())).clamp(1, MAX_PAGE_LIMIT) as u32;
        let sec = self.clone();
        self.ctx.store.fetch_session_history(
            limit,
            offset,
            filter.block_id.clone(),
            filter.start_date.clone(),
            filter.end_date.clone(),
            filter.query.clone(),
            move |res| match res {
                Ok(page) => {
                    if sec.state.borrow().request_gen != req_gen {
                        return;
                    }
                    let has_more_server = page.has_more && !page.sessions.is_empty();
                    acc.extend(page.sessions);
                    if has_more_server && acc.len() < target_count {
                        sec.fetch_refresh_chunk(
                            filter,
                            req_gen,
                            target_count,
                            acc,
                            load_more_focus,
                        );
                        return;
                    }
                    {
                        let mut st = sec.state.borrow_mut();
                        if st.request_gen != req_gen {
                            return;
                        }
                        st.loading = false;
                        st.sessions = acc;
                        st.total = page.total;
                        st.has_more = page.has_more;
                    }
                    sec.render(false, Some(&load_more_focus));
                    if let Some(cb) = sec.on_sessions_loaded.borrow().as_ref() {
                        cb(&sec.state.borrow().sessions);
                    }
                }
                Err(e) => {
                    {
                        let mut st = sec.state.borrow_mut();
                        if st.request_gen != req_gen {
                            return;
                        }
                        st.loading = false;
                    }
                    sec.load_more.set_sensitive(true);
                    load_more_focus.restore();
                    let msg = format!(
                        "Couldn't load session history. {}",
                        crate::util::log_and_format_client_error(&e)
                    );
                    sec.ctx.toast_error(&msg);
                }
            },
        );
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
        let load_more_focus = AsyncFocusGuard::capture(&self.load_more);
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
                let mut fetch_ok = false;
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
                            fetch_ok = true;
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
                sec.render(fetch_ok, Some(&load_more_focus));
                if let Some(cb) = sec.on_sessions_loaded.borrow().as_ref() {
                    cb(&sec.state.borrow().sessions);
                }
            },
        );
    }

    fn render(&self, announce_status: bool, load_more_focus: Option<&AsyncFocusGuard>) {
        let (sessions, total, has_more, open_drafts) = {
            let st = self.state.borrow();
            (
                st.sessions.clone(),
                st.total,
                st.has_more,
                st.open_note_drafts.clone(),
            )
        };
        let empty = sessions.is_empty();
        let shown = sessions.len();
        let search_ref = self.search.upcast_ref::<gtk::Widget>();

        rebuild_listbox(&self.list, &[search_ref], |list| {
            list.set_visible(!empty);
            for rec in &sessions {
                let open_draft = open_drafts.get(&rec.id).map(String::as_str);
                list.append(&self.build_row(rec, open_draft));
            }
        });

        self.empty_label.set_visible(empty);
        let load_more_fallbacks = [self.list.upcast_ref::<gtk::Widget>(), search_ref];
        set_visible_with_fallback(&self.load_more, has_more, &load_more_fallbacks);
        self.load_more.set_sensitive(true);
        if let Some(guard) = load_more_focus {
            guard.restore_or_fallback(&load_more_fallbacks);
        }

        if total > 0 {
            self.group.set_description(Some(&format!(
                "Showing {shown} of {total} {}",
                if total == 1 { "session" } else { "sessions" }
            )));
        } else {
            self.group
                .set_description(Some("Focus sessions with inline notes"));
        }

        if announce_status {
            let msg = format_history_status_announcement(shown, total);
            self.ctx
                .announce(&msg, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }

    fn build_row(&self, rec: &SessionRecord, open_draft: Option<&str>) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .build();
        set_row_key(&row, &rec.id);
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

        crate::a11y::set_label(&row, display_name);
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

        let (editor_box, entry, save_btn, cancel_btn) =
            build_note_editor(rec, display_name, open_draft);
        outer.append(&editor_box);

        let controller = NoteEditorController {
            ctx: self.ctx.clone(),
            state: self.state.clone(),
            session_id: rec.id.clone(),
            display_name: display_name.to_string(),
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

    #[cfg(test)]
    pub(crate) fn new_for_test(ctx: &Rc<Ctx>) -> Self {
        Self::new(ctx)
    }

    #[cfg(test)]
    pub(crate) fn test_widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    #[cfg(test)]
    pub(crate) fn test_load_more(&self) -> &gtk::Button {
        &self.load_more
    }

    #[cfg(test)]
    pub(crate) fn test_search(&self) -> &gtk::SearchEntry {
        &self.search
    }

    #[cfg(test)]
    pub(crate) fn test_list(&self) -> &gtk::ListBox {
        &self.list
    }

    #[cfg(test)]
    pub(crate) fn apply_test_page(
        &self,
        sessions: Vec<SessionRecord>,
        total: usize,
        has_more: bool,
        announce_status: bool,
        load_more_focus: Option<&AsyncFocusGuard>,
    ) {
        {
            let mut st = self.state.borrow_mut();
            st.sessions = sessions;
            st.total = total;
            st.has_more = has_more;
            st.loading = false;
        }
        self.render(announce_status, load_more_focus);
    }
}

fn build_row_header(rec: &SessionRecord, display_name: &str) -> (adw::WrapBox, gtk::Button) {
    let top = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(6)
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
        .build();
    let time_str = format_session_time(rec.start_ts, rec.end_ts);
    let dur_str = format_session_focus(rec.focus_seconds);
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

    let action_label = note_action_label(&rec.note);
    let edit_btn = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .tooltip_text(action_label)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    set_control_name(&edit_btn, "edit-note");
    a11y::set_label(
        &edit_btn,
        &format_note_button_a11y_label(&rec.note, display_name),
    );

    let actions = adw::WrapBox::builder()
        .child_spacing(8)
        .line_spacing(6)
        .align(1.0)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    actions.append(&pill);
    actions.append(&edit_btn);
    top.append(&actions);

    (top, edit_btn)
}

fn build_note_editor(
    rec: &SessionRecord,
    display_name: &str,
    open_draft: Option<&str>,
) -> (adw::WrapBox, gtk::Entry, gtk::Button, gtk::Button) {
    // Inline note editor (hidden until the user clicks Edit/Add note, or restored if open).
    let is_open = open_draft.is_some();
    let initial_text = open_draft.unwrap_or(&rec.note);
    let editor_box = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .visible(is_open)
        .build();
    let entry = gtk::Entry::builder()
        .text(initial_text)
        .placeholder_text("Add a note about this session…")
        .max_length(MAX_SESSION_NOTE_CHARS as i32)
        .width_chars(12)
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
    display_name: String,
    entry: gtk::Entry,
    save_btn: gtk::Button,
    cancel_btn: gtk::Button,
    editor_box: adw::WrapBox,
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
                let show = !ctrl.editor_box.get_visible();
                if show {
                    let initial = ctrl
                        .state
                        .borrow()
                        .open_note_drafts
                        .get(&ctrl.session_id)
                        .cloned()
                        .unwrap_or_else(|| ctrl.current_note.borrow().clone());
                    ctrl.state
                        .borrow_mut()
                        .open_note_drafts
                        .insert(ctrl.session_id.clone(), initial.clone());
                    ctrl.entry.set_text(&initial);
                    ctrl.editor_box.set_visible(true);
                    ctrl.entry.grab_focus();
                } else {
                    ctrl.state
                        .borrow_mut()
                        .open_note_drafts
                        .remove(&ctrl.session_id);
                    set_visible_with_fallback(
                        &ctrl.editor_box,
                        false,
                        &[ctrl.edit_btn.upcast_ref()],
                    );
                }
            });
        }
        {
            let ctrl = self.clone();
            self.entry.connect_changed(move |entry| {
                if ctrl.editor_box.get_visible() {
                    ctrl.state
                        .borrow_mut()
                        .open_note_drafts
                        .insert(ctrl.session_id.clone(), entry.text().to_string());
                }
            });
        }
        {
            let ctrl = self.clone();
            self.cancel_btn.connect_clicked(move |_| {
                ctrl.state
                    .borrow_mut()
                    .open_note_drafts
                    .remove(&ctrl.session_id);
                set_visible_with_fallback(&ctrl.editor_box, false, &[ctrl.edit_btn.upcast_ref()]);
                ctrl.entry.set_text(&ctrl.current_note.borrow());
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
        let focus_guard = AsyncFocusGuard::capture_any(
            &[
                self.entry.upcast_ref(),
                self.save_btn.upcast_ref(),
                self.cancel_btn.upcast_ref(),
            ],
            &self.entry,
        );
        self.saving.set(true);
        self.entry.set_sensitive(false);
        self.save_btn.set_sensitive(false);
        self.cancel_btn.set_sensitive(false);

        let ctrl = self.clone();
        let note_for_cb = new_note.clone();
        self.ctx
            .store
            .update_session_note(self.session_id.clone(), new_note, move |res| {
                ctrl.apply_save_result(note_for_cb, res, &focus_guard);
            });
    }

    fn apply_save_result(
        &self,
        new_note: String,
        res: Result<(), ClientError>,
        focus_guard: &AsyncFocusGuard,
    ) {
        self.saving.set(false);
        self.entry.set_sensitive(true);
        self.save_btn.set_sensitive(true);
        self.cancel_btn.set_sensitive(true);
        match res {
            Ok(()) => {
                *self.current_note.borrow_mut() = new_note.clone();
                {
                    let mut st = self.state.borrow_mut();
                    st.open_note_drafts.remove(&self.session_id);
                    if let Some(s) = st.sessions.iter_mut().find(|s| s.id == self.session_id) {
                        s.note = new_note.clone();
                    }
                }
                self.note_label.set_label(&new_note);
                self.note_label.set_visible(!new_note.is_empty());
                let action_label = note_action_label(&new_note);
                self.edit_btn.set_tooltip_text(Some(action_label));
                a11y::set_label(
                    &self.edit_btn,
                    &format_note_button_a11y_label(&new_note, &self.display_name),
                );
                set_visible_with_fallback(&self.editor_box, false, &[self.edit_btn.upcast_ref()]);
                focus_guard.restore_to(&self.edit_btn);
                self.ctx.announce(
                    "Session note saved.",
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            }
            Err(e) => {
                focus_guard.restore();
                let msg = format!(
                    "Couldn't save session note. {}",
                    crate::util::log_and_format_client_error(&e)
                );
                self.ctx.toast_error(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::tests::run_on_gtk_thread;
    use crate::window::tests::build_test_ctx;

    fn sample_session(id: &str, note: &str) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            block_id: "work".into(),
            block_name: "Deep Work".into(),
            trigger: SessionTrigger::Manual,
            start_ts: 1_797_422_400.0,
            end_ts: Some(1_797_424_200.0),
            focus_seconds: 1800.0,
            blocked_count: 0,
            note: note.into(),
        }
    }

    fn walk(root: &gtk::Widget, visit: &mut impl FnMut(&gtk::Widget)) {
        visit(root);
        let mut child = root.first_child();
        while let Some(c) = child {
            walk(&c, visit);
            child = c.next_sibling();
        }
    }

    #[test]
    fn open_inline_note_draft_and_active_query_survive_rerender() {
        run_on_gtk_thread(|| {
            let (_app, _store, ctx) = build_test_ctx(vec![]);
            let section = SessionHistorySection::new(&ctx);

            // Seed two sessions and render.
            {
                let mut st = section.state.borrow_mut();
                st.sessions = vec![
                    sample_session("s1", "initial note"),
                    sample_session("s2", ""),
                ];
                st.total = 2;
            }
            section.render(false, None);

            // Open the first row's inline note editor and type an unsaved draft.
            let first_row = section
                .list
                .row_at_index(0)
                .expect("expected first session row");
            let mut edit_btn: Option<gtk::Button> = None;
            let mut note_entry: Option<gtk::Entry> = None;
            walk(first_row.upcast_ref(), &mut |w| {
                if edit_btn.is_none()
                    && let Some(btn) = w.downcast_ref::<gtk::Button>()
                    && btn.icon_name().as_deref() == Some("document-edit-symbolic")
                {
                    edit_btn = Some(btn.clone());
                }
                if note_entry.is_none()
                    && let Some(entry) = w.downcast_ref::<gtk::Entry>()
                {
                    note_entry = Some(entry.clone());
                }
            });
            let edit_btn = edit_btn.expect("expected edit note button");
            let note_entry = note_entry.expect("expected inline note entry");
            edit_btn.emit_clicked();
            note_entry.set_text("unsaved reflection draft");

            // Simulate a refresh re-rendering the list with updated session data.
            section.render(false, None);

            let refreshed_row = section
                .list
                .row_at_index(0)
                .expect("expected refreshed first session row");
            let mut refreshed_entry: Option<gtk::Entry> = None;
            walk(refreshed_row.upcast_ref(), &mut |w| {
                if refreshed_entry.is_none()
                    && let Some(entry) = w.downcast_ref::<gtk::Entry>()
                {
                    refreshed_entry = Some(entry.clone());
                }
            });
            let refreshed_entry = refreshed_entry.expect("expected inline note entry after render");
            assert!(
                refreshed_entry.parent().is_some_and(|p| p.get_visible()),
                "inline note editor must remain open after refresh re-render"
            );
            assert_eq!(
                refreshed_entry.text().as_str(),
                "unsaved reflection draft",
                "unsaved inline note draft must be preserved across refresh re-render"
            );

            // Verify active_query reflects trimmed search box text.
            assert_eq!(section.active_query(), None);
            section.search.set_text("  reflection  ");
            assert_eq!(section.active_query().as_deref(), Some("reflection"));
            section.search.set_text("   ");
            assert_eq!(section.active_query(), None);
        });
    }
}
