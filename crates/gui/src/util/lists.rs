//! Focus-preserving `gtk::ListBox` helpers.

use adw::prelude::*;

use super::focus::{focus_fallback, focus_widget};

const ROW_KEY_PREFIX: &str = "dw-key:";
const CONTROL_NAME_PREFIX: &str = "dw-ctrl:";

/// Tag a `gtk::ListBoxRow` with a stable key used to restore focus across rebuilds.
pub fn set_row_key(row: &impl IsA<gtk::ListBoxRow>, key: &str) {
    row.upcast_ref::<gtk::ListBoxRow>()
        .set_widget_name(&format!("{ROW_KEY_PREFIX}{key}"));
}

/// Tag an interactive descendant inside a `gtk::ListBoxRow` with a stable control name.
pub fn set_control_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    widget.set_widget_name(&format!("{CONTROL_NAME_PREFIX}{name}"));
}

/// The rows of `list`, from top to bottom.
pub fn list_rows(list: &gtk::ListBox) -> impl Iterator<Item = gtk::ListBoxRow> {
    (0..).map_while(|i| list.row_at_index(i))
}

pub fn row_key(row: &gtk::ListBoxRow) -> Option<String> {
    row.widget_name()
        .as_str()
        .strip_prefix(ROW_KEY_PREFIX)
        .map(str::to_string)
}

fn direct_row(list: &gtk::ListBox, widget: &gtk::Widget) -> Option<gtk::ListBoxRow> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let mut cur = widget.clone();
    loop {
        let parent = cur.parent()?;
        if parent == *list_widget {
            return cur.downcast::<gtk::ListBoxRow>().ok();
        }
        cur = parent;
    }
}

fn saved_control_name(row: &gtk::ListBoxRow, focused: &gtk::Widget) -> Option<String> {
    let row_widget = row.upcast_ref::<gtk::Widget>();
    let mut cur = focused.clone();
    while cur != *row_widget {
        if let Some(name) = cur.widget_name().as_str().strip_prefix(CONTROL_NAME_PREFIX) {
            return Some(name.to_string());
        }
        cur = cur.parent()?;
    }
    None
}

fn find_control(root: &gtk::Widget, ctrl_widget_name: &str) -> Option<gtk::Widget> {
    let mut child = root.first_child();
    while let Some(c) = child {
        if c.widget_name().as_str() == ctrl_widget_name {
            return Some(c);
        }
        if let Some(found) = find_control(&c, ctrl_widget_name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn focus_control(row: &gtk::ListBoxRow, control_name: &str) -> bool {
    let target_name = format!("{CONTROL_NAME_PREFIX}{control_name}");
    find_control(row.upcast_ref(), &target_name).is_some_and(|w| focus_widget(&w))
}

pub(super) fn focus_row_default(row: &gtk::ListBoxRow) -> bool {
    if !row.is_visible() || !row.is_sensitive() {
        return false;
    }
    if row.grab_focus() {
        return true;
    }
    row.child_focus(gtk::DirectionType::TabForward)
}

struct SavedListFocus {
    row_key: Option<String>,
    row_index: i32,
    control_name: Option<String>,
}

fn capture_list_focus(list: &gtk::ListBox) -> Option<SavedListFocus> {
    let list_widget = list.upcast_ref::<gtk::Widget>();
    let focused = list_widget.root().and_then(|r| r.focus())?;
    if focused == *list_widget {
        return Some(SavedListFocus {
            row_key: None,
            row_index: 0,
            control_name: None,
        });
    }
    let row = direct_row(list, &focused)?;
    Some(SavedListFocus {
        row_key: row_key(&row),
        row_index: row.index(),
        control_name: saved_control_name(&row, &focused),
    })
}

fn restore_list_focus(list: &gtk::ListBox, saved: SavedListFocus, fallbacks: &[&gtk::Widget]) {
    let rows: Vec<_> = list_rows(list).collect();

    if list.is_visible() && !rows.is_empty() {
        if let Some(key) = &saved.row_key
            && let Some(row) = rows
                .iter()
                .find(|r| row_key(r).as_deref() == Some(key.as_str()))
        {
            if let Some(ctrl) = &saved.control_name
                && focus_control(row, ctrl)
            {
                return;
            }
            if focus_row_default(row) {
                return;
            }
        }

        let n = rows.len();
        let start = saved.row_index.max(0).min((n - 1) as i32) as usize;
        let mut order = Vec::with_capacity(n);
        order.push(start);
        for d in 1..n {
            if start + d < n {
                order.push(start + d);
            }
            if start >= d {
                order.push(start - d);
            }
        }

        if let Some(ctrl) = &saved.control_name {
            for &idx in &order {
                if focus_control(&rows[idx], ctrl) {
                    return;
                }
            }
        }
        for &idx in &order {
            if focus_row_default(&rows[idx]) {
                return;
            }
        }
    }

    for fb in fallbacks {
        if focus_fallback(fb) {
            return;
        }
    }
}

/// Focus a row in `list` matching `key`, falling back to the nearest surviving row
/// around `row_index`, then the first visible, sensitive widget in `fallbacks`.
pub fn focus_listbox(
    list: &gtk::ListBox,
    key: Option<&str>,
    row_index: i32,
    fallbacks: &[&gtk::Widget],
) {
    restore_list_focus(
        list,
        SavedListFocus {
            row_key: key.map(str::to_string),
            row_index,
            control_name: None,
        },
        fallbacks,
    );
}

/// Rebuild a `gtk::ListBox` while preserving keyboard focus when it lies inside the list.
///
/// Before clearing rows, captures the focused row's stable key (or index) and any named
/// descendant control. After `build` appends new rows and updates visibility, restores focus
/// to the matching row/control, the closest surviving row, or the first focusable fallback.
pub fn rebuild_listbox(
    list: &gtk::ListBox,
    fallbacks: &[&gtk::Widget],
    build: impl FnOnce(&gtk::ListBox),
) {
    let saved = capture_list_focus(list);
    if saved.is_some()
        && let Some(root) = list.root()
    {
        // `adw::Dialog` would clear the new focus when the widget that had it is
        // freed, unless that one lost it before.
        root.set_focus(gtk::Widget::NONE);
    }
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    build(list);
    if let Some(saved) = saved {
        restore_list_focus(list, saved, fallbacks);
    }
}

#[cfg(test)]
mod tests;
