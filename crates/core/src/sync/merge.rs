//! What to make of values that two computers changed.

use std::collections::BTreeSet;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::{SharedBlock, SharedSession};
use crate::model::{AppMode, BlockConfig, CustomList, LockKind, WebsiteMode};

/// Times this close, in seconds, are the same: the clocks of two computers differ, and
/// the service moves its timers along when the clock is set.
const SLACK: f64 = 30.0;

/// Kinds of [`Item`](super::file::Item), in the order in which they are taken over:
/// blocks refer to lists, and the rest to blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    List,
    Block,
    Setting,
    Pause,
    Session,
}

impl Kind {
    const ALL: [Self; 5] = [
        Self::List,
        Self::Block,
        Self::Setting,
        Self::Pause,
        Self::Session,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Block => "block",
            Self::Setting => "setting",
            Self::Pause => "pause",
            Self::Session => "session",
        }
    }

    pub fn key(self, id: &str) -> String {
        format!("{}/{id}", self.name())
    }

    /// `None` for what only newer versions of DeepWork know.
    pub fn of(key: &str) -> Option<(Self, &str)> {
        let (name, id) = key.split_once('/')?;
        let kind = Self::ALL.into_iter().find(|kind| kind.name() == name)?;
        Some((kind, id))
    }

    /// Whether it's about what a block is doing.
    pub fn is_run(self) -> bool {
        matches!(self, Self::Pause | Self::Session)
    }
}

pub(super) fn read<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    T::deserialize(value?).ok()
}

pub(super) fn write(value: impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("plain data")
}

fn is_near(a: f64, b: f64) -> bool {
    (a - b).abs() <= SLACK
}

/// A session that still runs for a while.
pub(super) fn running(value: Option<&Value>, now: f64) -> Option<SharedSession> {
    read(value).filter(|session: &SharedSession| session.until > now + SLACK)
}

pub(super) fn pause_end(value: Option<&Value>, now: f64) -> f64 {
    read(value).filter(|end| *end > now + SLACK).unwrap_or(0.0)
}

/// Moves times in `a` that are about the same as in `b` to exactly those, and forgets
/// the ones that are over.
fn align(a: &mut BlockConfig, b: &mut BlockConfig, now: f64) {
    for config in [&mut *a, &mut *b] {
        config.one_off_sessions.retain(|s| s[1] > now + SLACK);
        if config.protect_until <= now + SLACK {
            config.protect_until = 0.0;
        }
    }
    if is_near(a.protect_until, b.protect_until) {
        a.protect_until = b.protect_until;
    }
    for (a, b) in a.one_off_sessions.iter_mut().zip(&b.one_off_sessions) {
        if is_near(a[0], b[0]) && is_near(a[1], b[1]) {
            *a = *b;
        }
    }
}

/// Whether two values mean the same right now.
pub(super) fn same(kind: Kind, a: Option<&Value>, b: Option<&Value>, now: f64) -> bool {
    match kind {
        _ if a == b => true,
        Kind::Block => match (read::<SharedBlock>(a), read::<SharedBlock>(b)) {
            (Some(mut a), Some(mut b)) => {
                align(&mut a.config, &mut b.config, now);
                a == b
            }
            _ => false,
        },
        Kind::List => match (read::<CustomList>(a), read::<CustomList>(b)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
        Kind::Setting => false,
        Kind::Pause => is_near(pause_end(a, now), pause_end(b, now)),
        Kind::Session => match (running(a, now), running(b, now)) {
            (Some(a), Some(b)) => is_near(a.until, b.until) && a.pomodoro == b.pomodoro,
            (a, b) => a.is_none() && b.is_none(),
        },
    }
}

/// The longer one.
fn longer(a: Option<&Value>, b: Option<&Value>, now: f64) -> Option<Value> {
    let until = |value| running(value, now).map_or(0.0, |session| session.until);
    if until(a) > until(b) { a } else { b }.cloned()
}

/// Both changes of a value that was `base` before. Where they can't both be, `later`
/// counts.
pub(super) fn merge(
    kind: Kind,
    base: Option<&Value>,
    earlier: Option<&Value>,
    later: Option<&Value>,
    now: f64,
) -> Option<Value> {
    match (kind, earlier, later) {
        // Field by field: they may have some that this version doesn't know.
        (Kind::Block, Some(earlier), Some(later)) => {
            let mut merged = merge_fields(base, earlier, later);
            keep_password(&mut merged, earlier, later);
            Some(merged)
        }
        (Kind::List, Some(earlier), Some(later)) => Some(merge_fields(base, earlier, later)),
        _ if same(kind, earlier, base, now) => later.cloned(),
        _ if same(kind, later, base, now) => earlier.cloned(),
        (Kind::Session, Some(_), Some(_)) => longer(earlier, later, now),
        _ => later.cloned(),
    }
}

/// Merges objects field by field, and arrays entry by entry. A field that's missing
/// has its default.
fn merge_fields(base: Option<&Value>, earlier: &Value, later: &Value) -> Value {
    let (Value::Object(a), Value::Object(b)) = (earlier, later) else {
        return later.clone();
    };
    let base = base.and_then(Value::as_object);
    let names: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut merged = Map::new();
    for name in names {
        let (was, a, b) = (
            base.and_then(|base| base.get(name)),
            a.get(name),
            b.get(name),
        );
        let value = match (a, b) {
            _ if a == was => b.cloned(),
            _ if b == was => a.cloned(),
            (Some(a @ Value::Object(_)), Some(b @ Value::Object(_))) => {
                Some(merge_fields(was, a, b))
            }
            (Some(Value::Array(_)), _) | (_, Some(Value::Array(_))) => {
                Some(merge_entries(was, a, b))
            }
            _ => b.cloned(),
        };
        if let Some(value) = value {
            merged.insert(name.clone(), value);
        }
    }
    merged.into()
}

fn merge_entries(base: Option<&Value>, earlier: Option<&Value>, later: Option<&Value>) -> Value {
    let entries = |value: Option<&Value>| -> Vec<Value> {
        value.and_then(Value::as_array).cloned().unwrap_or_default()
    };
    let text = |entry: &Value| entry.to_string();
    let texts = |entries: &[Value]| entries.iter().map(text).collect::<BTreeSet<_>>();
    let [base, earlier, mut merged] = [base, earlier, later].map(entries);
    let (was, kept, has) = (texts(&base), texts(&earlier), texts(&merged));
    merged.retain(|entry| !was.contains(&text(entry)) || kept.contains(&text(entry)));
    let added = |entry: &Value| !was.contains(&text(entry)) && !has.contains(&text(entry));
    merged.extend(earlier.into_iter().filter(added));
    merged.into()
}

/// A lock with a password needs one, whichever computer it's from.
fn keep_password(merged: &mut Value, earlier: &Value, later: &Value) {
    let Some(block) = read::<SharedBlock>(Some(merged)) else {
        return;
    };
    if block.config.lock != LockKind::Password || !block.password_hash.is_empty() {
        return;
    }
    let hashes = [later, earlier].map(|block| block.get("password_hash"));
    if let Some(hash) = hashes.into_iter().flatten().next() {
        merged["password_hash"] = hash.clone();
    }
}

/// What two computers have in common from now on that each had a value of its own, such
/// as a block with the same name. Nothing that either of them blocks gets lost.
pub(super) fn join(
    kind: Kind,
    mine: Option<&Value>,
    theirs: Option<&Value>,
    now: f64,
) -> Option<Value> {
    let (Some(a), Some(b)) = (mine, theirs) else {
        // Nobody misses a setting that has its default elsewhere.
        return mine.or(theirs).cloned();
    };
    match kind {
        Kind::Setting => theirs.cloned(),
        Kind::Pause if pause_end(theirs, now) > 0.0 => theirs.cloned(),
        Kind::Pause => mine.cloned(),
        Kind::Session => longer(mine, theirs, now),
        Kind::List => {
            let mut joined = b.clone();
            join_entries(&mut joined, a, "websites");
            Some(joined)
        }
        Kind::Block => Some(join_blocks(a, b)),
    }
}

fn join_entries(to: &mut Value, from: &Value, field: &str) {
    if from.get(field).is_some() {
        to[field] = merge_entries(None, from.get(field), to.get(field));
    }
}

/// Whether what they block can be put together.
pub(super) fn fit_together(a: &BlockConfig, b: &BlockConfig) -> bool {
    (a.website_mode, a.app_mode) == (b.website_mode, b.app_mode)
}

fn join_blocks(mine: &Value, theirs: &Value) -> Value {
    let mut joined = theirs.clone();
    let blocks = [mine, theirs].map(|block| read::<SharedBlock>(Some(block)));
    let [Some(a), Some(b)] = blocks.map(|block| block.map(|block| block.config)) else {
        return joined;
    };
    if !fit_together(&a, &b) {
        return joined;
    }
    let (Some(from), Some(to)) = (mine.get("config"), joined.get_mut("config")) else {
        return joined;
    };
    if a.website_mode == WebsiteMode::Block {
        for field in ["websites", "lists", "url_patterns"] {
            join_entries(to, from, field);
        }
    }
    if a.app_mode == AppMode::Block {
        join_entries(to, from, "apps");
    }
    join_entries(to, from, "window_titles");
    join_entries(to, from, "one_off_sessions");
    if !b.schedule_enabled && a.schedule_enabled {
        to["schedule"] = write(a.schedule);
        to["schedule_enabled"] = true.into();
    }
    joined
}
