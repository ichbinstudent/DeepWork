//! Lets a language model on this computer rate window titles for Focus Coach.
//!
//! The service neither has the model nor starts programs for it. While a session
//! runs, this app starts `deepwork-semantic` in the user's account, asks the service
//! which title it can't judge, and hands back what the title means. Without the app,
//! the model, or that program, the coach only uses its rules.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use deepwork_core::client::Client;
use deepwork_core::coach::{CoachStatus, RatedTitle};
use gtk::glib;

use crate::prefs;
use crate::store::Store;
use crate::util::spawn;

mod model;

pub use model::SIZE as MODEL_SIZE;

const PROGRAM: &str = if cfg!(windows) {
    "deepwork-semantic.exe"
} else {
    "deepwork-semantic"
};
/// How often the service is asked whether there is a new title.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// What the settings show about the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    Missing,
    /// How many bytes are there.
    Downloading(u64),
    Installed,
}

/// Whether titles are rated, the model for it, and the thread that does it.
pub struct SemanticCoach {
    store: Rc<Store>,
    folder: PathBuf,
    source: &'static str,
    program: PathBuf,
    is_on: Cell<bool>,
    has_model: Cell<bool>,
    download: RefCell<Option<Arc<model::Progress>>>,
    error: RefCell<Option<String>>,
    rater: RefCell<Option<Rater>>,
    /// What shows its state.
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl SemanticCoach {
    pub fn new(store: &Rc<Store>) -> Rc<Self> {
        let folder = glib::user_data_dir().join("deepwork").join("title-model");
        let coach = Self::with(store, folder, model::SOURCE, find_program());
        coach.is_on.set(prefs::load_semantic_coach());
        coach
    }

    fn with(
        store: &Rc<Store>,
        folder: PathBuf,
        source: &'static str,
        program: PathBuf,
    ) -> Rc<Self> {
        model::remove_parts(&folder);
        Rc::new(Self {
            store: store.clone(),
            has_model: Cell::new(model::is_installed(&folder)),
            folder,
            source,
            program,
            is_on: Cell::new(false),
            download: RefCell::default(),
            error: RefCell::default(),
            rater: RefCell::default(),
            listeners: RefCell::default(),
        })
    }

    /// Calls `f` when something changed.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    fn tell_changed(&self) {
        let listeners = self.listeners.borrow().clone();
        listeners.iter().for_each(|f| f());
    }

    /// Whether the user wants it and it's possible.
    pub fn is_on(&self) -> bool {
        self.is_on.get() && self.has_model.get()
    }

    pub fn turn(self: &Rc<Self>, on: bool) {
        self.is_on.set(on);
        prefs::save_semantic_coach(on);
        self.error.take();
        self.follow_session();
        self.tell_changed();
    }

    pub fn model(&self) -> ModelState {
        match &*self.download.borrow() {
            Some(progress) => ModelState::Downloading(progress.bytes()),
            None if self.has_model.get() => ModelState::Installed,
            None => ModelState::Missing,
        }
    }

    /// Why the last download failed, or why titles aren't rated.
    pub fn error(&self) -> Option<String> {
        self.error.borrow().clone()
    }

    /// Downloads the model, and turns the rating on: that is what it's for.
    pub fn download(self: &Rc<Self>) {
        if self.download.borrow().is_some() {
            return;
        }
        let progress = Arc::<model::Progress>::default();
        self.download.replace(Some(progress.clone()));
        self.error.take();
        let (folder, source) = (self.folder.clone(), self.source);
        let task = gtk::gio::spawn_blocking(with!([progress], move || {
            model::download(&folder, source, &progress)
        }));
        self.tell_changed();
        glib::timeout_add_local(
            Duration::from_millis(250),
            with!([this = self], move || {
                if this.download.borrow().is_none() {
                    return glib::ControlFlow::Break;
                }
                this.tell_changed();
                glib::ControlFlow::Continue
            }),
        );
        let this = self.clone();
        spawn(async move {
            let crashed = |_| Err("The download failed.".into());
            let result = task.await.unwrap_or_else(crashed);
            this.download.take();
            this.has_model.set(model::is_installed(&this.folder));
            match result {
                Ok(()) => this.turn(true),
                Err(_) if progress.is_cancelled() => this.tell_changed(),
                Err(error) => {
                    this.error.replace(Some(error));
                    this.tell_changed();
                }
            }
        });
    }

    pub fn cancel_download(&self) {
        if let Some(progress) = &*self.download.borrow() {
            progress.cancel();
        }
    }

    pub fn delete_model(self: &Rc<Self>) {
        let deleted = model::delete(&self.folder);
        self.has_model.set(model::is_installed(&self.folder));
        self.turn(self.is_on());
        self.error.replace(deleted.err());
        self.tell_changed();
    }

    /// Starts or stops rating titles, as the service says whether a session runs.
    pub fn follow_session(self: &Rc<Self>) {
        let status = self.store.status();
        let session = status.as_ref().and_then(|status| status.coach.as_ref());
        let session = session.filter(|_| self.is_on());
        let mut rater = self.rater.borrow_mut();
        let id = |session: &CoachStatus| session.session_id.clone();
        // One that failed isn't started again before the next session.
        if rater.as_ref().map(|rater| &rater.session_id) == session.map(id).as_ref() {
            return;
        }
        *rater = session.map(|session| self.rate_titles_of(session));
    }

    fn rate_titles_of(self: &Rc<Self>, session: &CoachStatus) -> Rater {
        let stop = Arc::new(AtomicBool::new(false));
        let job = RatingJob {
            client: self.store.client(),
            program: self.program.clone(),
            model: self.folder.clone(),
            session_id: session.session_id.clone(),
            goal: session.intent.clone(),
            stop: stop.clone(),
        };
        let (failed, failure) = async_channel::bounded(1);
        std::thread::spawn(move || {
            if let Err(error) = job.run() {
                eprintln!("deepwork: titles aren't rated: {error}");
                let _ = failed.send_blocking(error);
            }
        });
        spawn(show_failure(Rc::downgrade(self), failure));
        Rater {
            session_id: session.session_id.clone(),
            stop,
        }
    }
}

/// Shows why the thread ended, if it wasn't told to.
async fn show_failure(
    coach: std::rc::Weak<SemanticCoach>,
    failure: async_channel::Receiver<String>,
) {
    let Ok(error) = failure.recv().await else {
        return;
    };
    if let Some(coach) = coach.upgrade() {
        coach
            .error
            .replace(Some(format!("Titles aren't rated: {error}")));
        coach.tell_changed();
    }
}

/// The thread that rates the titles of a session. It ends when this is dropped.
struct Rater {
    session_id: String,
    stop: Arc<AtomicBool>,
}

impl Drop for Rater {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct RatingJob {
    client: Client,
    program: PathBuf,
    model: PathBuf,
    session_id: String,
    goal: String,
    stop: Arc<AtomicBool>,
}

impl RatingJob {
    fn run(self) -> Result<(), String> {
        let mut command = Command::new(&self.program);
        command
            .arg(&self.model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = without_console(&mut command)
            .spawn()
            .map_err(|e| format!("{} didn't start: {e}", self.program.display()))?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let (input, output) = pipes.ok_or("no connection to the language model")?;
        let result = self.rate(input, BufReader::new(output));
        // It has ended by itself by now, as its input has. This is only to be sure.
        let _ = child.kill();
        let _ = child.wait();
        // Then it may have been stopped amid an answer.
        result.or_else(|error| {
            if self.is_stopped() {
                Ok(())
            } else {
                Err(error)
            }
        })
    }

    fn rate(
        &self,
        mut input: ChildStdin,
        mut output: BufReader<ChildStdout>,
    ) -> Result<(), String> {
        let mut say = |text: &str| -> std::io::Result<()> {
            let line = serde_json::to_string(text)?;
            writeln!(input, "{line}")
        };
        let mut hear = || -> std::io::Result<RatedTitle> {
            let mut line = String::new();
            output.read_line(&mut line)?;
            Ok(serde_json::from_str(&line)?)
        };
        let ended = |e: std::io::Error| format!("the language model ended: {e}");
        say(&self.goal).map_err(ended)?;
        let mut rated = None;
        while !self.is_stopped() {
            // The service may be restarting. The app finds out when the session is over.
            let next = self.client.coach_rate_title(&self.session_id, rated.take());
            let Ok(Some(title)) = next else {
                std::thread::sleep(ASK_EVERY);
                continue;
            };
            say(&title).map_err(ended)?;
            rated = Some(hear().map_err(ended)?);
        }
        Ok(())
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Next to this app, or where the Linux packages have it.
fn find_program() -> PathBuf {
    let app = std::env::current_exe().unwrap_or_default();
    let folder = app.parent().unwrap_or(Path::new(""));
    let next_to_app = folder.join(PROGRAM);
    if next_to_app.exists() || cfg!(windows) {
        return next_to_app;
    }
    folder.join("../lib/deepwork").join(PROGRAM)
}

/// Keeps Windows from opening a console window for a program without one of its own.
fn without_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
pub mod tests;
