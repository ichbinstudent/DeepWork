//! Helpers for the tests of all crates.

use std::cell::Cell;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::{Serialize, de::DeserializeOwned};

use crate::model::{fixed_zone, pin_zone};

thread_local! {
    static CLOCK: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Stops the clock of this thread at `ts`, and shows it in UTC.
pub fn stop_clock(ts: f64) {
    CLOCK.set(Some(ts));
    pin_zone(fixed_zone(0));
}

/// Lets it run again.
pub fn start_clock() {
    CLOCK.set(None);
    crate::model::PINNED_ZONE.set(None);
}

pub(crate) fn stopped_clock() -> Option<f64> {
    CLOCK.get()
}

/// The cells of a table: its lines, split at each `|`, without `# comments`.
pub fn rows<const N: usize>(table: &str) -> impl Iterator<Item = [&str; N]> {
    let lines = table
        .trim()
        .lines()
        .filter(|line| !line.trim_start().starts_with("# "));
    lines.map(|line| {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        cells.try_into().unwrap_or_else(|_| panic!("{line}"))
    })
}

/// `value` with other `fields`: JSON without the braces around it.
pub fn changed<T: Serialize + DeserializeOwned>(value: &T, fields: &str) -> T {
    let mut object = serde_json::to_value(value).unwrap();
    let fields: serde_json::Map<_, _> = serde_json::from_str(&format!("{{{fields}}}")).unwrap();
    object.as_object_mut().unwrap().extend(fields);
    serde_json::from_value(object).unwrap()
}

/// Waits until `done`, for up to 10 seconds.
#[track_caller]
pub fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 10, "still waiting");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An empty folder that is removed with everything in it when it is dropped.
pub struct TempDir(PathBuf);

pub fn temp_dir() -> TempDir {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("deepwork-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    TempDir(path)
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
mod synced;

#[cfg(unix)]
pub use {mock::MockDaemon, synced::Machine};

#[cfg(unix)]
mod mock {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::{TempDir, temp_dir};
    use crate::client::Client;
    use crate::protocol::{Request, Response};

    type Answer = Mutex<dyn FnMut(Request, usize, usize) -> Response + Send>;

    /// Stands in for the service on its own socket.
    pub struct MockDaemon {
        path: PathBuf,
        stop: Arc<AtomicBool>,
        answer: Arc<Answer>,
        server: Option<thread::JoinHandle<()>>,
        _dir: TempDir,
    }

    impl MockDaemon {
        /// Replies to each request with what `answer` returns.
        pub fn start(mut answer: impl FnMut(Request) -> Response + Send + 'static) -> Self {
            Self::start_at(None, usize::MAX, move |request, _, _| answer(request))
        }

        /// Also tells `answer` the number of the connection (from 0) and of
        /// the request on it (from 1), and closes a connection after
        /// `max_requests`.
        pub fn start_at(
            path: Option<&Path>,
            max_requests: usize,
            answer: impl FnMut(Request, usize, usize) -> Response + Send + 'static,
        ) -> Self {
            let dir = temp_dir();
            let path = path.map_or_else(|| dir.join("socket"), Path::to_path_buf);
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let answer: Arc<Answer> = Arc::new(Mutex::new(answer));
            let (stopped, answer_bg) = (stop.clone(), answer.clone());
            let server = thread::spawn(move || {
                for (number, stream) in listener.incoming().enumerate() {
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let (stream, answer) = (stream.unwrap(), answer_bg.clone());
                    thread::spawn(move || {
                        let requests = BufReader::new(&stream).lines().map_while(Result::ok);
                        for (n, line) in requests.take(max_requests).enumerate() {
                            let request = serde_json::from_str(&line).unwrap();
                            let response = answer.lock().unwrap()(request, number, n + 1);
                            let response = serde_json::to_string(&response).unwrap() + "\n";
                            if (&stream).write_all(response.as_bytes()).is_err() {
                                break;
                            }
                        }
                    });
                }
            });
            Self {
                path,
                stop,
                answer,
                server: Some(server),
                _dir: dir,
            }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        pub fn client(&self) -> Client {
            Client::new(self.path.to_string_lossy())
        }
    }

    impl Drop for MockDaemon {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = UnixStream::connect(&self.path);
            let _ = self.server.take().unwrap().join();
            let _ = std::fs::remove_file(&self.path);
            if !thread::panicking() {
                assert!(!self.answer.is_poisoned(), "answering a request failed");
            }
        }
    }
}
