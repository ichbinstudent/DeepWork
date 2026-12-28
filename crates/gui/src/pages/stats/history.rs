//! Searchable, paginated Session History section with inline note editing.

use gtk::{AccessibleAnnouncementPriority as Priority, Align, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::english_list;
use deepwork_core::model::format_local_timestamp;
use deepwork_core::protocol::{MAX_SESSION_NOTE_CHARS, SessionRecord, SessionTrigger};
use deepwork_core::sync::JointSession;

use super::{Filter, Whose};
use crate::a11y;
use crate::sync::Everyone;
use crate::util::{
    AsyncFocusGuard, Debounce, Margins, boxed_list, focus_total, icon_button_labeled, list_rows,
    plural, rebuild_listbox, row_key, set_control_name, set_row_key, set_visible_with_fallback,
    vbox, wire_search_escape, wrap_label,
};
use crate::window::Ctx;

const DESCRIPTION: &str = "Focus sessions with inline notes";
const PAGE_SIZE: usize = 25;
/// How many sessions the service returns at once.
const MAX_SESSIONS: usize = 200;

fn trigger_label(trigger: SessionTrigger) -> &'static str {
    match trigger {
        SessionTrigger::Manual => "Manual",
        SessionTrigger::Scheduled => "Scheduled",
        SessionTrigger::UsageLimit => "Usage limit",
        SessionTrigger::Freeze => "Freeze",
        SessionTrigger::Unknown => "Other",
    }
}

/// When a session was, how long, and how much it stopped.
pub(super) fn describe(rec: &SessionRecord) -> String {
    let start = Some(format_local_timestamp(rec.start_ts, "%b %-d, %H:%M"));
    let start = start
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".into());
    let end = match rec.end_ts.map(|end| format_local_timestamp(end, "%H:%M")) {
        Some(end) if end.is_empty() => end,
        Some(end) => format!("–{end}"),
        None => " · Active".into(),
    };
    // A session was there, so it's never "0m".
    let focus = if rec.focus_seconds < 60.0 {
        "<1m".into()
    } else {
        focus_total(rec.focus_seconds)
    };
    let mut text = format!("{start}{end} · {focus}");
    if rec.blocked_count > 0 {
        let blocked = plural(rec.blocked_count as usize, "distraction", "distractions");
        text += &format!(" · {blocked} blocked");
    }
    text
}

/// On which other computers a session was, to go after [`describe`].
pub(super) fn elsewhere(joint: &JointSession) -> String {
    let others = &joint.computers[usize::from(joint.is_here).min(joint.computers.len())..];
    match (others, joint.is_here) {
        ([], _) => String::new(),
        (others, true) => format!(" · also on {}", english_list(others)),
        (others, false) => format!(" · on {}", english_list(others)),
    }
}

pub(super) fn shown_text(shown: usize, total: usize) -> String {
    if shown == 0 {
        return "No sessions match the current filter.".into();
    }
    format!(
        "Showing {shown} of {}",
        plural(total, "session", "sessions")
    )
}

#[derive(Default)]
struct State {
    filter: Filter,
    everyone: Everyone,
    sessions: Vec<JointSession>,
    /// Counts requests: an answer only matters if there's no newer one.
    request: u64,
    loading: bool,
    /// What's typed into open note editors, by session ID.
    drafts: HashMap<String, String>,
}

type OnLoaded = Box<dyn Fn(&[JointSession])>;

pub(crate) struct History {
    ctx: Rc<Ctx>,
    pub(crate) widget: adw::PreferencesGroup,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    empty: gtk::Label,
    more: gtk::Button,
    state: RefCell<State>,
    searches: Debounce,
    on_loaded: OnLoaded,
}

impl History {
    pub(crate) fn new(ctx: &Rc<Ctx>, on_loaded: impl Fn(&[JointSession]) + 'static) -> Rc<Self> {
        let widget = adw::PreferencesGroup::builder()
            .title("Session history")
            .description(DESCRIPTION)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search sessions by block or note…")
            .margin_bottom(8)
            .build();
        a11y::set_label(&search, "Search session history");
        wire_search_escape(&search, || {});
        let list = boxed_list("Session history");
        let empty = wrap_label(shown_text(0, 0))
            .margin_top(6)
            .css_classes(["muted-text"])
            .visible(false)
            .build();
        let more = gtk::Button::builder()
            .label("Load more")
            .halign(Align::Center)
            .margin_top(10)
            .visible(false)
            .build();
        for part in widgets![search, list, empty, more] {
            widget.add(part);
        }
        let ctx = ctx.clone();
        let (state, on_loaded) = (RefCell::default(), Box::new(on_loaded));
        let history = Rc::new(Self {
            ctx,
            widget,
            search,
            list,
            empty,
            more,
            state,
            searches: Debounce::new(200),
            on_loaded,
        });
        history
            .search
            .connect_search_changed(with!([this = history], move |_| {
                let search = with!([this], move || {
                    this.state.borrow_mut().filter.query = this.query();
                    this.load(vec![], PAGE_SIZE, true);
                });
                this.searches.run(search);
            }));
        history
            .more
            .connect_clicked(with!([this = history], move |_| {
                let (known, loading) = {
                    let state = this.state.borrow();
                    (state.sessions.clone(), state.loading)
                };
                if !loading {
                    let count = known.len() + PAGE_SIZE;
                    this.load(known, count, true);
                }
            }));
        history
    }

    /// What's in the search field.
    pub(super) fn query(&self) -> Option<String> {
        let text = self.search.text().trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// Show the sessions of another block or range, or of other computers.
    pub(super) fn show(self: &Rc<Self>, mut filter: Filter, everyone: Everyone) {
        let mut state = self.state.borrow_mut();
        filter.query.clone_from(&state.filter.query);
        let is_same = state.request > 0 && state.filter == filter;
        let has_news = filter.whose != Whose::This && state.everyone != everyone;
        state.everyone = everyone;
        state.filter = filter;
        drop(state);
        if !is_same {
            self.load(vec![], PAGE_SIZE, false);
        } else if has_news {
            self.refresh();
        }
    }

    /// Load again what's shown.
    pub(super) fn refresh(self: &Rc<Self>) {
        let shown = self.state.borrow().sessions.len();
        self.load(vec![], shown.max(PAGE_SIZE), false);
    }

    /// Load the sessions after the `known` ones until there are `count`.
    fn load(self: &Rc<Self>, known: Vec<JointSession>, count: usize, announce: bool) {
        let focus = AsyncFocusGuard::capture(&self.more);
        self.more.set_sensitive(false);
        let mut state = self.state.borrow_mut();
        state.request += 1;
        state.loading = true;
        let (request, filter) = (state.request, state.filter.clone());
        let everyone = state.everyone.clone();
        glib::spawn_future_local(with!([this = self], async move {
            let mut sessions = known;
            let result = loop {
                let (offset, filter) = (sessions.len(), filter.clone());
                let everyone = everyone.clone();
                let limit = (count - offset).min(MAX_SESSIONS);
                let page = this
                    .ctx
                    .store
                    .call(move |c| filter.sessions(c, &everyone, offset, limit))
                    .await;
                if this.state.borrow().request != request {
                    return;
                }
                let page = match page {
                    Ok(page) => page,
                    Err(e) => break Err(e),
                };
                let done = !page.has_more || page.sessions.is_empty();
                sessions.extend(page.sessions);
                if done || sessions.len() >= count {
                    break Ok((page.total, page.has_more));
                }
            };
            this.state.borrow_mut().loading = false;
            match result {
                Ok((total, has_more)) => {
                    (this.on_loaded)(&sessions);
                    this.set_sessions(sessions, total, has_more);
                    focus.restore_or_fallback(&widgets![this.list, this.search]);
                    if announce {
                        let shown = this.state.borrow().sessions.len();
                        this.ctx
                            .announce(&shown_text(shown, total), Priority::Medium);
                    }
                }
                Err(e) => {
                    this.more.set_sensitive(true);
                    focus.restore();
                    this.ctx.toast_failure("Couldn't load session history.", &e);
                }
            }
        }));
    }

    pub(crate) fn set_sessions(
        self: &Rc<Self>,
        sessions: Vec<JointSession>,
        total: usize,
        has_more: bool,
    ) {
        let shown = sessions.len();
        rebuild_listbox(&self.list, &widgets![self.search], |list| {
            list.set_visible(shown > 0);
            sessions
                .iter()
                .for_each(|rec| list.append(&self.row(rec).0));
        });
        self.empty.set_visible(shown == 0);
        let text = shown_text(shown, total);
        self.widget
            .set_description(Some(if total > 0 { &text } else { DESCRIPTION }));
        set_visible_with_fallback(&self.more, has_more, &widgets![self.list, self.search]);
        self.more.set_sensitive(true);
        self.state.borrow_mut().sessions = sessions;
    }

    /// The row of a session, and its button to edit the note.
    fn row(self: &Rc<Self>, joint: &JointSession) -> (gtk::ListBoxRow, gtk::Button) {
        let rec = &joint.session;
        let name = if rec.block_name.trim().is_empty() {
            &rec.block_id
        } else {
            &rec.block_name
        };
        let wrap = || crate::util::wrap_box(8, 6);
        let info = vbox(2).hexpand(true).build();
        let details = wrap_label(describe(rec) + &elsewhere(joint))
            .css_classes(["caption", "muted-text"])
            .build();
        append!(info; wrap_label(name).build(), details);

        let trigger = trigger_label(rec.trigger);
        let trigger = a11y::labeled_pill(trigger, "", &format!("Session trigger: {trigger}"));
        let action = if rec.note.is_empty() {
            "Add note"
        } else {
            "Edit note"
        };
        let edit = icon_button_labeled(
            "document-edit-symbolic",
            action,
            &format!("{action} for {name}"),
        );
        set_control_name(&edit, "edit-note");
        // Only the service that counted it can change it.
        edit.set_visible(joint.is_here);
        let actions = wrap()
            .align(1.0)
            .hexpand(true)
            .valign(Align::Center)
            .build();
        append!(actions; trigger, edit);
        let top = wrap().build();
        append!(top; info, actions);

        let draft = self.state.borrow().drafts.get(&rec.id).cloned();
        let editor = wrap().child_spacing(6).visible(draft.is_some()).build();
        let entry = gtk::Entry::builder()
            .text(draft.as_ref().unwrap_or(&rec.note))
            .placeholder_text("Add a note about this session…")
            .max_length(MAX_SESSION_NOTE_CHARS as i32)
            .width_chars(12)
            .hexpand(true)
            .build();
        a11y::set_label(&entry, &format!("Session note for {name}"));
        let save = gtk::Button::with_label("Save");
        save.add_css_class("suggested-action");
        let cancel = gtk::Button::with_label("Cancel");
        append!(editor; entry, save, cancel);

        let note = wrap_label(&rec.note)
            .css_classes(["muted-text"])
            .visible(!rec.note.is_empty())
            .build();
        let content = vbox(6).margins(10, 14).build();
        append!(content; top, note, editor);
        let row = gtk::ListBoxRow::builder()
            .activatable(false)
            .selectable(false)
            .child(&content)
            .build();
        set_row_key(&row, &rec.id);
        a11y::set_label(&row, name);

        for button in [&edit, &cancel] {
            button.connect_clicked(with!([this = self, rec, editor, entry, edit], move |_| {
                if editor.get_visible() {
                    this.state.borrow_mut().drafts.remove(&rec.id);
                    set_visible_with_fallback(&editor, false, &widgets![edit]);
                } else {
                    entry.set_text(&rec.note);
                    this.state
                        .borrow_mut()
                        .drafts
                        .insert(rec.id.clone(), rec.note.clone());
                    editor.set_visible(true);
                    entry.grab_focus();
                }
            }));
        }
        entry.connect_changed(with!([this = self, id = rec.id, editor], move |entry| {
            if editor.get_visible() {
                this.state
                    .borrow_mut()
                    .drafts
                    .insert(id.clone(), entry.text().into());
            }
        }));
        let save_note = with!(
            [this = self, id = rec.id, editor],
            move |entry: &gtk::Entry| {
                this.save_note(id.clone(), &editor, entry);
            }
        );
        save.connect_clicked(with!([entry, save_note], move |_| save_note(&entry)));
        entry.connect_activate(save_note);
        (row, edit)
    }

    fn save_note(self: &Rc<Self>, id: String, editor: &adw::WrapBox, entry: &gtk::Entry) {
        let focus = AsyncFocusGuard::capture_any(&widgets![editor], entry);
        editor.set_sensitive(false);
        let note = entry.text().trim().to_string();
        let saved = self
            .ctx
            .store
            .call(with!([id], move |client| client.update_session_note(&id, &note)));
        glib::spawn_future_local(with!([this = self, editor], async move {
            match saved.await {
                Ok(saved) => {
                    let mut state = this.state.borrow_mut();
                    state.drafts.remove(&id);
                    let mut sessions = state.sessions.iter_mut().map(|joint| &mut joint.session);
                    if let Some(rec) = sessions.find(|rec| rec.id == id) {
                        rec.note.clone_from(&saved.note);
                    }
                    drop(state);
                    // The row again, with the new note and without the editor.
                    if let Some(old) =
                        list_rows(&this.list).find(|row| row_key(row).as_ref() == Some(&id))
                    {
                        let rec = this.state.borrow().sessions[old.index() as usize].clone();
                        let (row, edit) = this.row(&rec);
                        this.list.insert(&row, old.index());
                        this.list.remove(&old);
                        focus.restore_or_fallback(&widgets![edit]);
                    }
                    this.ctx.announce("Session note saved.", Priority::Medium);
                }
                Err(e) => {
                    editor.set_sensitive(true);
                    focus.restore();
                    this.ctx.toast_failure("Couldn't save session note.", &e);
                }
            }
        }));
    }
}
