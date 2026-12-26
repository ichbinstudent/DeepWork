use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, mem};

use serde_json::Value;

use super::crypt::Unreadable;
use super::file::{
    ComputerFile, FORMAT, Items, Seen, history_file_name, history_owner, order, owner,
};
use super::history::HistoryFile;
use super::memory::{Here, KeptHistory, history_path, load_histories, save_histories};
use super::merge::{self, Kind, fit_together, join, merge, read, running, same, write};
use super::{
    Computer, Entry, Histories, History, Memory, OtherHistory, Place, Service, SharedBlock,
    SyncChange, SyncCode, SyncConfigs, SyncState,
};
use crate::client::ClientError;
use crate::model::{CustomList, EXIT_COOLDOWN_SECONDS, Settings, random_text};
use crate::protocol::ErrorCode;

/// How long, in seconds, until a change that the service refused is tried again.
const RETRY: f64 = 20.0;
/// The same if only the wait has to be over with which one weakens a block that is on.
const RETRY_AFTER_WAIT: f64 = EXIT_COOLDOWN_SECONDS + 1.0;
/// How often a file is written if nothing changed, so that the others see that this
/// computer is still there.
const SIGN_OF_LIFE: f64 = 3600.0;
/// How often the others get new statistics.
const HISTORY_EVERY: f64 = 900.0;
/// How long, in milliseconds, others can take to hear that something was deleted.
const KEEP_DELETED: u64 = 400 * 86_400_000;

/// Another computer with the same code.
#[derive(Debug, Clone, PartialEq)]
pub struct OtherComputer {
    pub computer: Computer,
    /// When it last wrote its file.
    pub seen_at: f64,
}

/// A change from another computer that isn't possible here right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// For the user, in a sentence.
    pub text: String,
    /// It can't come, as long as this computer is what it is.
    pub is_impossible: bool,
}

/// What keeps the computers from syncing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The folder can't be used.
    Place(String),
    /// The service of this computer doesn't answer.
    Service(String),
    /// Another computer has a newer version of DeepWork.
    Outdated(String),
    /// All of the files there belong to computers with another code.
    OtherCode,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Place(error) | Self::Service(error) => f.write_str(error),
            Self::Outdated(name) => {
                write!(
                    f,
                    "“{name}” has a newer DeepWork. Update it on this computer, too"
                )
            }
            Self::OtherCode => {
                f.write_str("The files in this folder belong to computers with another code")
            }
        }
    }
}

/// How things are after a [`Engine::cycle`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub problem: Option<Problem>,
    /// When this computer last left something for the others (0: never). It does so at
    /// least once an hour.
    pub worked_at: f64,
    pub others: Vec<OtherComputer>,
    pub waiting: Vec<Waiting>,
    /// Whether it's still to join the others, whose files aren't there yet.
    pub is_joining: bool,
}

struct Other {
    tag: String,
    file: Result<ComputerFile, Unreadable>,
}

struct Refused {
    seen: Seen,
    at: f64,
    retry_after: f64,
    /// `None` if it only takes a moment.
    waiting: Option<Waiting>,
}

/// Syncs the service of this computer with the other computers. One at a time: it
/// keeps others out of its [`Memory`] as long as it's there.
pub struct Engine {
    memory: Memory,
    path: PathBuf,
    place: Box<dyn Place>,
    /// When somebody looked there last, and what's wrong with it.
    looked_at: f64,
    place_problem: Option<String>,
    _lock: Lock,
    /// Of this run of the program.
    run: String,
    /// By the name of the file.
    others: BTreeMap<String, Other>,
    /// The file of this computer, as it was written last.
    own_tag: String,
    written_at: f64,
    /// The files of the others have changed.
    has_mail: bool,
    /// What the others don't know yet.
    has_news: bool,
    is_changed: bool,
    config_tag: String,
    configs: SyncConfigs,
    refused: BTreeMap<String, Refused>,
    /// The statistics of this computer, as the others have them, and since when.
    history: Option<History>,
    history_at: f64,
    /// Those of the others, by the name of the file.
    kept: BTreeMap<String, KeptHistory>,
    /// Whether `histories` has to be put together again.
    is_history_new: bool,
    histories: Histories,
}

impl Engine {
    /// `None` if sync is off. An error if another program does it already.
    pub fn open(path: &Path) -> Result<Option<Self>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let lock = lock(path)?;
        let Some(memory) = Memory::load(path)? else {
            return Ok(None);
        };
        Ok(Some(Self::with(memory, path, lock)))
    }

    /// Turns sync on.
    pub fn start(memory: Memory, path: &Path) -> Result<Self, String> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)
                .map_err(|e| format!("Couldn't create {}: {e}", folder.display()))?;
        }
        let lock = lock(path)?;
        memory.save(path)?;
        Ok(Self::with(memory, path, lock))
    }

    fn with(memory: Memory, path: &Path, lock: Lock) -> Self {
        Self {
            place: memory.place.open(),
            memory,
            path: path.into(),
            looked_at: 0.0,
            place_problem: None,
            _lock: lock,
            run: random_text(8),
            others: BTreeMap::new(),
            own_tag: String::new(),
            written_at: 0.0,
            has_mail: false,
            has_news: false,
            is_changed: false,
            config_tag: String::new(),
            configs: SyncConfigs::default(),
            refused: BTreeMap::new(),
            history: None,
            history_at: 0.0,
            kept: load_histories(path),
            is_history_new: true,
            histories: Histories::default(),
        }
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// The statistics of the other computers.
    pub fn histories(&self) -> &Histories {
        &self.histories
    }

    /// Leaves out the waits before looking or trying again.
    pub fn hurry(&mut self) {
        self.looked_at = 0.0;
        self.history_at = 0.0;
        self.refused.clear();
    }

    /// Whether sessions run on all computers.
    pub fn share_sessions(&mut self, on: bool) {
        self.memory.shares_sessions = on;
        // What happens in the meantime isn't a change of the user's.
        self.memory.here.retain(|key, _| !is_run(key));
        self.refused.retain(|key, _| !is_run(key));
        self.is_changed = true;
    }

    /// Turns sync off. The blocks stay, here and on the others.
    pub fn stop(self) -> Result<(), String> {
        // The others can do without them, and the folder may be gone.
        for name in own_files(&self.memory.computer) {
            let _ = self.place.remove(&name);
        }
        let _ = fs::remove_file(history_path(&self.path));
        fs::remove_file(&self.path)
            .map_err(|e| format!("Couldn't delete {}: {e}", self.path.display()))
    }

    /// Removes the files of a computer that isn't used any more. One that is comes back.
    pub fn forget(&mut self, computer: &Computer) -> Result<(), String> {
        for name in own_files(computer) {
            self.place.remove(&name)?;
            self.others.remove(&name);
            self.is_history_new |= self.kept.remove(&name).is_some();
        }
        Ok(())
    }

    /// Exchanges what changed on this computer and on the others.
    pub fn cycle(&mut self, service: &dyn Service, now: f64) -> Report {
        let is_due = !(0.0..self.place.look_every()).contains(&(now - self.looked_at));
        if is_due {
            self.looked_at = now;
            self.place_problem = self.read_place().err();
        }
        if self.memory.is_joining {
            let is_alone = self.files().next().is_none();
            self.memory.is_joining = is_alone;
            self.is_changed |= !self.memory.is_joining;
        }
        let mut problem = None;
        if !self.memory.is_joining {
            if mem::take(&mut self.has_mail) {
                self.take_over(now);
            }
            if let Err(error) = self.follow_service(service, now) {
                problem = Some(Problem::Service(error.to_string()));
            }
        }
        // Before the others get to know it: this computer must not forget what it
        // said.
        let mut saved = Ok(());
        if mem::take(&mut self.is_changed) {
            saved = self.memory.save(&self.path);
            self.is_changed = saved.is_err();
        }
        if self.place_problem.is_none() && saved.is_ok() {
            let written = self.write_own(now);
            let written = written.and_then(|()| self.write_history(service, now));
            self.place_problem = written.err();
        }
        if mem::take(&mut self.is_history_new) {
            self.gather_histories();
        }
        let place = self.place_problem.clone().or(saved.err());
        Report {
            problem: place
                .map(Problem::Place)
                .or(problem)
                .or_else(|| self.file_problem()),
            worked_at: self.memory.written_at,
            others: self.other_computers(),
            waiting: self
                .refused
                .values()
                .filter_map(|r| r.waiting.clone())
                .collect(),
            is_joining: self.memory.is_joining,
        }
    }

    fn files(&self) -> impl Iterator<Item = &ComputerFile> {
        let files = self
            .others
            .values()
            .filter_map(|other| other.file.as_ref().ok());
        files.filter(|file| file.format <= FORMAT)
    }

    fn other_computers(&self) -> Vec<OtherComputer> {
        let files = self
            .others
            .values()
            .filter_map(|other| other.file.as_ref().ok());
        let mut others: Vec<_> = files
            .map(|file| OtherComputer {
                computer: file.computer.clone(),
                seen_at: file.written_at,
            })
            .collect();
        others.sort_by_key(|other| other.computer.name.to_lowercase());
        others
    }

    fn file_problem(&self) -> Option<Problem> {
        let newer = |other: &Other| {
            let file = other.file.as_ref().ok().filter(|f| f.format > FORMAT)?;
            Some(Problem::Outdated(file.computer.name.clone()))
        };
        let is_foreign = |other: &Other| matches!(other.file, Err(Unreadable::OtherCode));
        self.others.values().find_map(newer).or_else(|| {
            let is_all = !self.others.is_empty() && self.others.values().all(is_foreign);
            is_all.then_some(Problem::OtherCode)
        })
    }

    /// Reads the files that changed.
    fn read_place(&mut self) -> Result<(), String> {
        let entries = self.place.list()?;
        let names: BTreeSet<&String> = entries.iter().map(|entry| &entry.name).collect();
        self.others.retain(|name, _| names.contains(name));
        let known = self.kept.len();
        self.kept.retain(|name, _| names.contains(name));
        self.is_history_new |= self.kept.len() < known;
        if !names.contains(&history_file_name(&self.memory.computer.id)) {
            self.history = None;
            self.history_at = 0.0;
        }
        if !names.contains(&self.memory.computer.file_name()) {
            self.own_tag.clear();
            self.has_news = true;
        }
        let code = self.memory.code();
        for entry in &entries {
            if history_owner(&entry.name).is_some() {
                self.read_history(&code, entry);
                continue;
            }
            let is_own = entry.name == self.memory.computer.file_name();
            let known = if is_own {
                Some(&self.own_tag)
            } else {
                self.others.get(&entry.name).map(|other| &other.tag)
            };
            let Some(id) = owner(&entry.name).filter(|_| known != Some(&entry.tag)) else {
                continue;
            };
            // It may be on its way still: the next time then.
            let Ok(bytes) = self.place.read(&entry.name) else {
                continue;
            };
            let file = ComputerFile::open(&code, id, &bytes);
            if is_own {
                self.check_own(file);
                self.own_tag.clone_from(&entry.tag);
                continue;
            }
            if file == Err(Unreadable::Broken)
                && self.others.get(&entry.name).is_some_and(|o| o.file.is_ok())
            {
                // Half written. What it said before still counts.
                continue;
            }
            self.has_mail = true;
            let tag = entry.tag.clone();
            self.others.insert(entry.name.clone(), Other { tag, file });
        }
        Ok(())
    }

    /// Two computers may have the same memory: a copy of the disk, or a virtual
    /// machine. The one that notices becomes another computer.
    fn check_own(&mut self, file: Result<ComputerFile, Unreadable>) {
        let is_from_another = match file {
            Ok(file) if self.written_at > 0.0 => file.run != self.run,
            Ok(file) => file.count > self.memory.count,
            Err(_) => false,
        };
        if is_from_another {
            self.memory.computer.id = Computer::this().id;
            self.own_tag.clear();
            self.history = None;
            self.history_at = 0.0;
            self.is_changed = true;
        }
        self.has_news |= is_from_another;
    }

    /// Writes the file of this computer if there is something new in it.
    fn write_own(&mut self, now: f64) -> Result<(), String> {
        let is_due = !(0.0..SIGN_OF_LIFE).contains(&(now - self.written_at));
        if self.memory.is_joining || !self.has_news && !is_due {
            return Ok(());
        }
        let is_new = |deleted_at: u64| (now * 1000.0) as u64 <= deleted_at + KEEP_DELETED;
        self.memory
            .items
            .retain(|_, item| item.value.is_some() || is_new(item.at));
        self.memory.count += 1;
        let this = Computer::this();
        self.memory.computer = Computer {
            id: mem::take(&mut self.memory.computer.id),
            ..this
        };
        self.memory.save(&self.path)?;
        let file = ComputerFile {
            format: FORMAT,
            computer: self.memory.computer.clone(),
            count: self.memory.count,
            run: self.run.clone(),
            written_at: now,
            items: self.memory.items.clone(),
        };
        let name = file.computer.file_name();
        self.place.write(&name, &file.seal(&self.memory.code()))?;
        self.written_at = now;
        self.memory.written_at = now;
        self.is_changed = true;
        self.has_news = false;
        if let Ok(entries) = self.place.list() {
            let own = entries.into_iter().find(|entry| entry.name == name);
            self.own_tag = own.map(|entry| entry.tag).unwrap_or_default();
        }
        Ok(())
    }

    fn read_history(&mut self, code: &SyncCode, entry: &Entry) {
        let Entry { name, tag } = entry;
        let is_known = self.kept.get(name).is_some_and(|kept| kept.tag == *tag);
        if is_known || *name == history_file_name(&self.memory.computer.id) {
            return;
        }
        // It may be on its way still: the next time then.
        let Ok(bytes) = self.place.read(name) else {
            return;
        };
        let file = match HistoryFile::open(code, name, &bytes) {
            Ok(file) => Some(file).filter(|file| file.format <= FORMAT),
            Err(Unreadable::OtherCode) => None,
            Err(Unreadable::Broken) => return,
        };
        let tag = tag.clone();
        self.kept.insert(name.clone(), KeptHistory { tag, file });
        self.is_history_new = true;
    }

    /// Writes the statistics of this computer every now and then if there is more.
    fn write_history(&mut self, service: &dyn Service, now: f64) -> Result<(), String> {
        let is_due = !(0.0..HISTORY_EVERY).contains(&(now - self.history_at));
        if self.memory.is_joining || !is_due {
            return Ok(());
        }
        // The report says already if the service doesn't answer.
        let Ok(mut history) = service.history() else {
            return Ok(());
        };
        let ids = self.memory.ids.iter();
        let ids: BTreeMap<&str, &String> = ids.map(|(shared, id)| (&id[..], shared)).collect();
        history.rename(|id| {
            ids.get(id)
                .map_or_else(|| id.into(), |shared| (*shared).clone())
        });
        if self.history.as_ref() != Some(&history) {
            let file = HistoryFile {
                format: FORMAT,
                computer: self.memory.computer.clone(),
                written_at: now,
                history,
            };
            let name = history_file_name(&file.computer.id);
            self.place.write(&name, &file.seal(&self.memory.code()))?;
            self.history = Some(file.history);
        }
        self.history_at = now;
        Ok(())
    }

    fn gather_histories(&mut self) {
        // Without them it takes a moment longer after the next start.
        let _ = save_histories(&self.path, &self.kept);
        let ids = &self.memory.ids;
        let files = self.kept.values().filter_map(|kept| kept.file.as_ref());
        let others = files.map(|file| {
            let mut history = file.history.clone();
            history.rename(|id| ids.get(id).map_or(id, String::as_str).into());
            OtherHistory {
                computer: file.computer.clone(),
                history,
            }
        });
        let mut others: Vec<_> = others.collect();
        others.sort_by_key(|other| other.computer.name.to_lowercase());
        self.histories = others.into();
    }

    /// Notes what is newer on the others.
    fn take_over(&mut self, now: f64) {
        let theirs: Vec<Items> = self.files().map(|file| file.items.clone()).collect();
        for (key, item) in theirs.into_iter().flatten() {
            let Some(mine) = self.memory.items.get(&key) else {
                self.memory.items.insert(key, item);
                self.has_news = true;
                self.is_changed = true;
                continue;
            };
            let is_newer = match order(&mine.seen, &item.seen) {
                Some(Ordering::Less) => true,
                // The computer whose change came first puts both together.
                None => item.is_later_than(mine),
                _ => false,
            };
            if !is_newer {
                continue;
            }
            let at_once = order(&mine.seen, &item.seen).is_none();
            let before = self.memory.before.remove(&key).filter(|_| at_once);
            let kind = Kind::of(&key).map(|(kind, _)| kind);
            let both = before.zip(kind).map(|(before, kind)| {
                let (mine, theirs) = (mine.value.as_ref(), item.value.as_ref());
                let both = merge(kind, before.as_ref(), mine, theirs, now);
                (!same(kind, both.as_ref(), theirs, now)).then_some(both)
            });
            let mut seen = item.seen.clone();
            for (id, count) in &mine.seen {
                let has = seen.entry(id.clone()).or_default();
                *has = (*has).max(*count);
            }
            let theirs = item.value.clone();
            self.memory.items.insert(key.clone(), item);
            if let Some(both) = both.flatten() {
                self.memory.put(&key, both, seen, now);
                self.memory.before.insert(key, theirs);
            }
            self.has_news = true;
            self.is_changed = true;
        }
        self.forget_before();
    }

    /// Once all of the others have a change of this computer, what it was before that
    /// doesn't matter any more.
    fn forget_before(&mut self) {
        let files: Vec<_> = self.files().map(|file| &file.items).collect();
        let have = |key: &String| {
            let mine = &self.memory.items[key];
            files.iter().all(|items| {
                let theirs = items.get(key).map(|item| order(&mine.seen, &item.seen));
                matches!(theirs, Some(Some(Ordering::Less | Ordering::Equal)))
            })
        };
        let known: Vec<String> = self
            .memory
            .before
            .keys()
            .filter(|k| have(k))
            .cloned()
            .collect();
        self.is_changed |= !known.is_empty();
        for key in known {
            self.memory.before.remove(&key);
        }
    }

    /// Notes what changed on this computer, and has the service take over the rest.
    fn follow_service(&mut self, service: &dyn Service, now: f64) -> Result<(), ClientError> {
        let state = self.ask(service)?;
        if state.store_id != self.memory.store_id {
            self.memory.forget_here();
            self.memory.store_id.clone_from(&state.store_id);
            self.refused.clear();
            self.is_history_new = true;
            self.is_changed = true;
        }
        self.recognize();
        let local = self.local(&state, now);
        self.note_changes(&local, now);
        let done = self.apply(service, local, now)?;
        if done.is_empty() {
            return Ok(());
        }
        self.config_tag.clear();
        let state = self.ask(service)?;
        let mut local = self.local(&state, now);
        for key in done {
            self.agree(&key, local.remove(&key));
        }
        Ok(())
    }

    fn ask(&mut self, service: &dyn Service) -> Result<SyncState, ClientError> {
        let mut state = service.state(&self.config_tag)?;
        if let Some(configs) = state.configs.take() {
            self.configs = configs;
            self.config_tag.clone_from(&state.config_tag);
        }
        Ok(state)
    }

    /// Finds blocks and lists of this computer among those of the others: ones that
    /// nobody has synced yet, and that have the same name.
    fn recognize(&mut self) {
        let Memory {
            items, here, ids, ..
        } = &mut self.memory;
        let taken: BTreeSet<String> = ids.values().cloned().collect();
        let is_new = |kind: Kind, id: &String| {
            let key = kind.key(id);
            !here.contains_key(&key) && !items.contains_key(&key) && !taken.contains(id)
        };
        let lists = self.configs.custom_lists.iter();
        let lists = lists.map(|list| (Kind::List, &list.id, &list.name, None));
        let blocks = self.configs.blocks.iter();
        let blocks = blocks.map(|(id, block)| {
            let config = &block.config;
            (Kind::Block, id, &config.name, Some(config))
        });
        let mut found: Vec<(String, String)> = Vec::new();
        for (kind, id, name, config) in lists.chain(blocks) {
            if !is_new(kind, id) {
                continue;
            }
            let is_same = |theirs: &&str| {
                let key = kind.key(theirs);
                let value = items.get(&key).and_then(|item| item.value.as_ref());
                let name_there = match config {
                    None => read::<CustomList>(value).map(|list| list.name),
                    Some(config) => read::<SharedBlock>(value)
                        .filter(|block| fit_together(&block.config, config))
                        .map(|block| block.config.name),
                };
                name_there.is_some_and(|there| there.to_lowercase() == name.to_lowercase())
                    && !here.contains_key(&key)
                    && !ids.contains_key(*theirs)
                    && !found.iter().any(|(found, _)| found == theirs)
            };
            let known = items.keys().filter_map(|key| Kind::of(key));
            let mut theirs = known.filter(|(of, _)| *of == kind).map(|(_, id)| id);
            if let Some(theirs) = theirs.find(is_same) {
                found.push((theirs.into(), id.clone()));
            }
        }
        self.is_changed |= !found.is_empty();
        if !found.is_empty() {
            self.is_history_new = true;
            self.history_at = 0.0;
        }
        ids.extend(found);
    }

    /// What this computer has, by the keys that all of them use.
    fn local(&self, state: &SyncState, now: f64) -> BTreeMap<String, Value> {
        let ids: BTreeMap<&String, &String> = self
            .memory
            .ids
            .iter()
            .map(|(shared, id)| (id, shared))
            .collect();
        let shared = |id: &String| ids.get(id).copied().unwrap_or(id).clone();
        let mut local = BTreeMap::new();
        for list in &self.configs.custom_lists {
            let id = shared(&list.id);
            let list = CustomList {
                id: String::new(),
                ..list.clone()
            };
            local.insert(Kind::List.key(&id), write(list));
        }
        for (id, block) in &self.configs.blocks {
            let mut block = block.clone();
            for list in &mut block.config.lists {
                *list = shared(list);
            }
            local.insert(Kind::Block.key(&shared(id)), write(block));
        }
        if let Value::Object(settings) = write(&self.configs.settings) {
            let settings = settings.into_iter();
            local.extend(settings.map(|(name, value)| (Kind::Setting.key(&name), value)));
        }
        if self.memory.shares_sessions {
            for (id, run) in &state.runs {
                let id = shared(id);
                if run.paused_until > now {
                    local.insert(Kind::Pause.key(&id), run.paused_until.into());
                }
                if let Some(session) = &run.session {
                    local.insert(Kind::Session.key(&id), write(session));
                }
            }
        }
        local
    }

    /// Whether the computers share this, and it makes sense on this one.
    fn is_shared(&self, key: &str) -> Option<(Kind, String)> {
        let (kind, id) = Kind::of(key)?;
        (!kind.is_run() || self.memory.shares_sessions).then(|| (kind, id.to_string()))
    }

    /// Gives what the user changed here since the last time a new version.
    fn note_changes(&mut self, local: &BTreeMap<String, Value>, now: f64) {
        let known: Vec<&String> = self.memory.here.keys().collect();
        let keys: BTreeSet<String> = known.into_iter().chain(local.keys()).cloned().collect();
        for key in keys {
            let Some((kind, id)) = self.is_shared(&key) else {
                continue;
            };
            if kind.is_run() && !local.contains_key(&Kind::Block.key(&id)) {
                // It ended with its block.
                self.memory.here.remove(&key);
                continue;
            }
            let mine = local.get(&key);
            let here = self.memory.here.get(&key);
            if here.is_some_and(|here| same(kind, here.value.as_ref(), mine, now)) {
                continue;
            }
            let item = self.memory.items.get(&key);
            let theirs = item.and_then(|item| item.value.as_ref());
            let both = match here {
                Some(here) => merge(kind, here.value.as_ref(), theirs, mine, now),
                None => join(kind, mine, theirs, now),
            };
            let mut version = item.map(|item| item.seen.clone());
            if item.is_none() || !same(kind, both.as_ref(), theirs, now) {
                let is_own = item.is_some_and(|item| item.by == self.memory.computer.id);
                let (theirs, seen) = (theirs.cloned(), version.unwrap_or_default());
                if !is_own || !self.memory.before.contains_key(&key) {
                    self.memory.before.insert(key.clone(), theirs);
                }
                self.memory.put(&key, both.clone(), seen, now);
                version = self.memory.items.get(&key).map(|item| item.seen.clone());
                self.has_news = true;
            }
            let here = Here {
                value: mine.cloned(),
                seen: version.filter(|_| same(kind, both.as_ref(), mine, now)),
            };
            self.memory.here.insert(key, here);
            self.is_changed = true;
        }
    }

    /// This computer has a version of an item, with this value.
    fn agree(&mut self, key: &str, value: Option<Value>) {
        let seen = self.memory.items.get(key).map(|item| item.seen.clone());
        self.memory.here.insert(key.into(), Here { value, seen });
        self.refused.remove(key);
        self.is_changed = true;
    }

    /// Has the service take over what's new. Returns the keys of what it did.
    fn apply(
        &mut self,
        service: &dyn Service,
        mut local: BTreeMap<String, Value>,
        now: f64,
    ) -> Result<Vec<String>, ClientError> {
        let version_here = |key: &String| self.memory.here.get(key).and_then(|h| h.seen.as_ref());
        let items = self.memory.items.iter();
        let mut open: Vec<_> = items
            .filter(|(key, item)| version_here(key) != Some(&item.seen))
            .filter_map(|(key, item)| {
                let (kind, id) = self.is_shared(key)?;
                Some((kind, id, key.clone(), item.clone()))
            })
            .collect();
        // Blocks go before the lists that they don't use any more.
        open.sort_by_key(|(kind, _, _, item)| (*kind == Kind::List && item.value.is_none(), *kind));
        self.refused
            .retain(|refused, _| open.iter().any(|(_, _, key, _)| key == refused));
        let mut done = Vec::new();
        // Some go together only, such as a weekly freeze and whether it's on.
        let mut settings = write(&self.configs.settings);
        let mut together = Vec::new();
        for (kind, id, key, item) in &open {
            let is_new = !same(*kind, item.value.as_ref(), local.get(key), now);
            if *kind == Kind::Setting && is_new && !self.is_tried(key, &item.seen, now) {
                put_field(&mut settings, id, item.value.as_ref());
                together.push(key.clone());
            }
        }
        if together.len() > 1
            && let Some(settings) = read::<Settings>(Some(&settings))
        {
            let change = SyncChange::Settings {
                settings: settings.clone(),
            };
            match service.apply(change) {
                Ok(()) => {
                    self.configs.settings = settings;
                    open.retain(|(_, _, key, _)| !together.contains(key));
                    done = together;
                }
                // One at a time, then.
                Err(ClientError::Refused { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        for (kind, id, key, item) in open {
            let value = item.value.as_ref();
            let mine = local.get(&key);
            if same(kind, value, mine, now) {
                let mine = mine.cloned();
                self.agree(&key, mine);
                continue;
            }
            if kind.is_run() && !local.contains_key(&Kind::Block.key(&id)) {
                continue;
            }
            if self.is_tried(&key, &item.seen, now) {
                continue;
            }
            let result = match self.change(kind, &id, value, now) {
                Some(change) => service.apply(change),
                None => Err(ClientError::Refused {
                    message: "It was made with a newer version of DeepWork".into(),
                    code: Some(ErrorCode::Unsupported),
                }),
            };
            match result {
                Ok(()) => {
                    if kind == Kind::Setting
                        && let Some(settings) = self.with_setting(&id, value)
                    {
                        self.configs.settings = settings;
                    }
                    if kind == Kind::Block
                        && let Some(value) = value
                    {
                        // Its session can start right away.
                        local.insert(key.clone(), value.clone());
                    }
                    done.push(key);
                }
                Err(ClientError::Refused { message, code }) => {
                    let takes_a_moment = code == Some(ErrorCode::Cooldown);
                    let waiting = self.waiting(kind, &id, value, (code, &message), now);
                    let refused = Refused {
                        at: now,
                        retry_after: if takes_a_moment {
                            RETRY_AFTER_WAIT
                        } else {
                            RETRY
                        },
                        waiting: (!takes_a_moment).then_some(waiting),
                        seen: item.seen,
                    };
                    self.refused.insert(key, refused);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(done)
    }

    /// Whether the service refused this version a moment ago.
    fn is_tried(&self, key: &str, seen: &Seen, now: f64) -> bool {
        let refused = self
            .refused
            .get(key)
            .filter(|refused| refused.seen == *seen);
        refused.is_some_and(|r| (0.0..r.retry_after).contains(&(now - r.at)))
    }

    /// The settings with another value for one of them.
    fn with_setting(&self, name: &str, value: Option<&Value>) -> Option<Settings> {
        let mut settings = write(&self.configs.settings);
        put_field(&mut settings, name, value);
        read(Some(&settings))
    }

    /// What to tell the service. `None` if this version doesn't understand it.
    fn change(&self, kind: Kind, id: &str, value: Option<&Value>, now: f64) -> Option<SyncChange> {
        let here = |id: &str| {
            self.memory
                .ids
                .get(id)
                .map_or(id, String::as_str)
                .to_string()
        };
        let id_here = here(id);
        Some(match kind {
            Kind::Block if value.is_none() => SyncChange::DeleteBlock { id: id_here },
            Kind::Block => {
                let mut block: Box<SharedBlock> = read(value)?;
                // Deleted on another computer at the same time.
                let is_deleted = |id: &String| {
                    let list = self.memory.items.get(&Kind::List.key(id));
                    list.is_some_and(|list| list.value.is_none())
                };
                block.config.lists.retain(|id| !is_deleted(id));
                for list in &mut block.config.lists {
                    *list = here(list);
                }
                SyncChange::PutBlock { id: id_here, block }
            }
            Kind::List if value.is_none() => SyncChange::DeleteList { id: id_here },
            Kind::List => {
                let list = CustomList {
                    id: id_here,
                    ..read(value)?
                };
                SyncChange::PutList { list }
            }
            Kind::Setting => SyncChange::Settings {
                settings: self.with_setting(id, value)?,
            },
            Kind::Pause => SyncChange::PauseSchedule {
                id: id_here,
                until: merge::pause_end(value, now),
            },
            Kind::Session => SyncChange::Session {
                id: id_here,
                session: running(value, now),
            },
        })
    }

    /// Why something from another computer isn't here yet.
    fn waiting(
        &self,
        kind: Kind,
        id: &str,
        value: Option<&Value>,
        (code, message): (Option<ErrorCode>, &str),
        now: f64,
    ) -> Waiting {
        let is_impossible = code != Some(ErrorCode::Locked);
        let here = self.memory.ids.get(id).map_or(id, String::as_str);
        let block = self.configs.blocks.get(here);
        let block_name = block.map(|block| block.config.name.clone());
        let name = match kind {
            Kind::List => read::<CustomList>(value).map(|list| list.name).or_else(|| {
                let mut lists = self.configs.custom_lists.iter();
                Some(lists.find(|list| list.id == here)?.name.clone())
            }),
            Kind::Setting => Some("The settings".into()),
            _ => block_name.or_else(|| read::<SharedBlock>(value).map(|block| block.config.name)),
        };
        let name = match name {
            Some(name) if kind != Kind::Setting => format!("“{name}”"),
            name => name.unwrap_or_else(|| "Something".into()),
        };
        let text = if is_impossible {
            format!("{name} can't be the same on this computer: {message}")
        } else {
            match kind {
                Kind::Block if value.is_none() => format!(
                    "{name} was deleted on another computer. Here it's locked, and goes when the \
                     lock ends"
                ),
                Kind::Session if running(value, now).is_some() => format!(
                    "The session of {name} changed on another computer. Here it's locked, and \
                     goes on as it is"
                ),
                Kind::Session => format!(
                    "{name} was stopped on another computer. Here it's locked, and goes on until \
                     it ends or you unlock it"
                ),
                Kind::Pause => format!(
                    "The schedule of {name} is paused on another computer. Here it's locked"
                ),
                Kind::Setting => format!(
                    "{name} changed on another computer. A block that is locked or on keeps them \
                     as they are here for now"
                ),
                _ => format!(
                    "{name} changed on another computer. Here it's locked, and changes when the \
                     lock ends"
                ),
            }
        };
        Waiting {
            text,
            is_impossible,
        }
    }
}

fn put_field(object: &mut Value, name: &str, value: Option<&Value>) {
    if let Value::Object(fields) = object {
        match value {
            Some(value) => fields.insert(name.into(), value.clone()),
            None => fields.remove(name),
        };
    }
}

fn own_files(computer: &Computer) -> [String; 2] {
    [computer.file_name(), history_file_name(&computer.id)]
}

fn is_run(key: &str) -> bool {
    Kind::of(key).is_some_and(|(kind, _)| kind.is_run())
}

/// Keeps other programs from syncing as long as it's there.
pub(super) struct Lock(fs::File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing the file isn't enough: a program that is just being started from this
        // one has it for a moment, too.
        let _ = self.0.unlock();
    }
}

pub(super) fn lock(path: &Path) -> Result<Lock, String> {
    let path = path.with_extension("lock");
    let open = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path);
    let file = open.map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(_) => Err("Another DeepWork program is syncing already".into()),
    }
}

/// What is in a place before this computer syncs with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// At least nothing that has fully arrived.
    Nothing,
    /// Files, but the code fits none of them.
    OtherCode,
    /// The computers with this code.
    Computers(Vec<Computer>),
}

pub fn look_into(place: &dyn Place, code: Option<&SyncCode>) -> Result<Found, String> {
    let mut entries = place.list()?;
    entries.retain(|entry| owner(&entry.name).is_some());
    if entries.is_empty() {
        return Ok(Found::Nothing);
    }
    let Some(code) = code else {
        return Ok(Found::OtherCode);
    };
    let open = |name: &str| {
        let bytes = place.read(name).map_err(|_| Unreadable::Broken)?;
        ComputerFile::open(code, owner(name).unwrap_or_default(), &bytes)
    };
    let files: Vec<_> = entries.iter().map(|entry| open(&entry.name)).collect();
    if files.contains(&Err(Unreadable::OtherCode)) && files.iter().all(Result::is_err) {
        return Ok(Found::OtherCode);
    }
    let computers: Vec<_> = files.into_iter().flatten().map(|f| f.computer).collect();
    Ok(if computers.is_empty() {
        Found::Nothing
    } else {
        Found::Computers(computers)
    })
}
