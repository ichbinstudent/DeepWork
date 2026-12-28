//! The statistics of several computers.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::crypt::{self, Unreadable, seal};
use super::file::history_file_name;
use super::{Computer, SyncCode};
use crate::model::add_times;
use crate::protocol::{DayStats, SessionRecord, Stats};

/// What a computer counted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub days: Stats,
    pub sessions: Vec<SessionRecord>,
}

impl History {
    /// Gives the blocks other IDs.
    pub(super) fn rename(&mut self, new: impl Fn(&str) -> String) {
        for day in self.days.values_mut() {
            let blocks = std::mem::take(&mut day.blocks).into_iter();
            day.blocks = blocks.map(|(id, block)| (new(&id), block)).collect();
        }
        for session in &mut self.sessions {
            session.block_id = new(&session.block_id);
        }
    }
}

/// The [`History`] of a computer for the others, with the IDs that all of them use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct HistoryFile {
    pub format: u32,
    pub computer: Computer,
    pub written_at: f64,
    pub history: History,
}

impl HistoryFile {
    pub fn seal(&self, code: &SyncCode) -> Vec<u8> {
        let text = serde_json::to_vec(self).expect("plain data");
        seal(code, &history_file_name(&self.computer.id), &text)
    }

    pub fn open(code: &SyncCode, name: &str, file: &[u8]) -> Result<Self, Unreadable> {
        let text = crypt::open(code, name, file)?;
        let mut file: Self = serde_json::from_slice(&text).map_err(|_| Unreadable::Broken)?;
        // Nobody knows how one goes on that isn't over yet.
        for session in &mut file.history.sessions {
            session.end_ts.get_or_insert(file.written_at);
        }
        Ok(file)
    }
}

/// Another computer, and what it counted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OtherHistory {
    pub computer: Computer,
    pub history: History,
}

/// What the other computers counted, with the IDs that blocks have on this one.
#[derive(Debug, Clone, Default)]
pub struct Histories(Arc<Vec<OtherHistory>>);

impl From<Vec<OtherHistory>> for Histories {
    fn from(all: Vec<OtherHistory>) -> Self {
        Self(Arc::new(all))
    }
}

impl Deref for Histories {
    type Target = [OtherHistory];

    fn deref(&self) -> &[OtherHistory] {
        &self.0
    }
}

/// Whether nothing was read since. That's quick, for something that long.
impl PartialEq for Histories {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.is_empty() && other.is_empty()
    }
}

/// Adds up numbers of the same day from several computers.
macro_rules! add_up {
    ($sum:expr, $parts:expr) => {{
        let (sum, parts) = ($sum, $parts);
        let focus: Vec<_> = parts
            .iter()
            .map(|part| (part.focus_seconds, &part.times[..]))
            .collect();
        sum.focus_seconds = together(&focus);
        for part in parts {
            add_times(&mut sum.times, &part.times);
            sum.blocked_apps = sum.blocked_apps.saturating_add(part.blocked_apps);
            sum.blocked_websites = sum.blocked_websites.saturating_add(part.blocked_websites);
            add_counts(&mut sum.apps, &part.apps);
            add_counts(&mut sum.websites, &part.websites);
        }
    }};
}

fn add_counts(sum: &mut BTreeMap<String, u32>, more: &BTreeMap<String, u32>) {
    for (name, count) in more {
        let sum = sum.entry(name.clone()).or_default();
        *sum = sum.saturating_add(*count);
    }
}

/// The seconds of focus on a day, given those of each computer and when they were. Time
/// that counted on two computers at once is there once.
fn together(parts: &[(f64, &[[u32; 2]])]) -> f64 {
    let minutes = |times: &[[u32; 2]]| -> u32 {
        let each = times
            .iter()
            .map(|[from, until]| until.saturating_sub(*from));
        each.sum()
    };
    let is_known = |(_, times): &&(f64, &[[u32; 2]])| minutes(times) > 0;
    let (known, unknown): (Vec<_>, Vec<_>) = parts.iter().partition(is_known);
    let edges: BTreeSet<u32> = known.iter().flat_map(|(_, times)| times.concat()).collect();
    let edges: Vec<u32> = edges.into_iter().collect();
    let between = edges.windows(2).map(|edges| {
        let is_on = |[from, until]: &[u32; 2]| *from <= edges[0] && edges[1] <= *until;
        let on = known.iter().filter(|(_, times)| times.iter().any(is_on));
        // Not every second of a minute has to count.
        let rate = on.map(|(seconds, times)| seconds / f64::from(minutes(times)));
        rate.fold(0.0, f64::max) * f64::from(edges[1] - edges[0])
    });
    let sum = between.sum::<f64>().min(86_400.0);
    // Older versions didn't note when it was. It may have been at the same time.
    unknown
        .iter()
        .map(|(seconds, _)| *seconds)
        .fold(sum, f64::max)
}

/// The statistics of several computers as if they were one.
pub fn combine(all: &[&Stats]) -> Stats {
    let dates: BTreeSet<&String> = all.iter().flat_map(|stats| stats.keys()).collect();
    let combined = dates.into_iter().map(|date| {
        let days: Vec<_> = all.iter().filter_map(|stats| stats.get(date)).collect();
        (date.clone(), combine_day(&days))
    });
    combined.collect()
}

/// The same for a single day.
pub fn combine_day(days: &[&DayStats]) -> DayStats {
    let mut sum = DayStats::default();
    add_up!(&mut sum, days);
    let ids: BTreeSet<&String> = days.iter().flat_map(|day| day.blocks.keys()).collect();
    for id in ids {
        let blocks: Vec<_> = days.iter().filter_map(|day| day.blocks.get(id)).collect();
        add_up!(sum.blocks.entry(id.clone()).or_default(), &blocks);
    }
    sum
}

/// A session, and on which computers it was.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct JointSession {
    #[serde(flatten)]
    pub session: SessionRecord,
    /// Their names, this one first. Empty if it's only about this one anyway.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<String>,
    /// Whether it was on this computer.
    #[serde(skip)]
    pub is_here: bool,
}

/// One of this computer.
impl From<SessionRecord> for JointSession {
    fn from(session: SessionRecord) -> Self {
        Self {
            session,
            computers: vec![],
            is_here: true,
        }
    }
}

/// The sessions of this computer and of others, the newest first. What was on for
/// several computers at once is there once.
pub fn join_sessions<'a>(
    this: &str,
    here: Vec<SessionRecord>,
    others: impl IntoIterator<Item = &'a OtherHistory>,
) -> Vec<JointSession> {
    let end = |session: &SessionRecord| session.end_ts.unwrap_or(f64::INFINITY);
    let length = |session: &SessionRecord| end(session) - session.start_ts;
    let joint = |session, name: &str, is_here| JointSession {
        session,
        computers: vec![name.into()],
        is_here,
    };
    let here = here.into_iter();
    let mut joined: Vec<_> = here.map(|session| joint(session, this, true)).collect();
    let mut theirs: Vec<(&String, &SessionRecord)> = Vec::new();
    for other in others {
        let sessions = other.history.sessions.iter();
        theirs.extend(sessions.map(|session| (&other.computer.name, session)));
    }
    theirs.sort_by(|(_, a), (_, b)| length(b).total_cmp(&length(a)));
    for (name, session) in theirs {
        let common = |known: &SessionRecord| {
            let from = known.start_ts.max(session.start_ts);
            end(known).min(end(session)) - from
        };
        // One computer can be on for only a part of it.
        let is_same = |joint: &&mut JointSession| {
            let known = &joint.session;
            let shorter = length(known).min(length(session));
            known.block_id == session.block_id && common(known) >= shorter / 2.0
        };
        let same = joined.iter_mut().filter(is_same);
        let Some(joint) = same.max_by(|a, b| common(&a.session).total_cmp(&common(&b.session)))
        else {
            joined.push(joint(session.clone(), name, false));
            continue;
        };
        if !joint.computers.contains(name) {
            joint.computers.push(name.clone());
        }
        let both = &mut joint.session;
        both.start_ts = both.start_ts.min(session.start_ts);
        both.end_ts = both.end_ts.map(|known| known.max(end(session)));
        // Time only counts where the user is.
        let focus = both.focus_seconds + session.focus_seconds;
        both.focus_seconds = focus.min(length(both).max(both.focus_seconds));
        both.blocked_count = both.blocked_count.saturating_add(session.blocked_count);
        if both.note.is_empty() {
            both.note.clone_from(&session.note);
        }
    }
    joined.sort_by(|a, b| b.session.start_ts.total_cmp(&a.session.start_ts));
    joined
}
