//! Threads for slow lookups: a socket's owner (`NETLINK_SOCK_DIAG`,
//! `/proc/net/tcp{,6}`) and `getaddrinfo`, which would stall the reactors.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use deepwork_core::Held;

/// Number of lookup threads per filter.
pub(super) const LOOKUP_WORKERS: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

/// The threads end with the pool, or after [`LookupPool::shutdown`].
pub(super) struct LookupPool(Mutex<Option<Sender<Job>>>);

impl LookupPool {
    pub(super) fn new(workers: usize) -> Self {
        let (jobs, next) = mpsc::channel::<Job>();
        let next = Arc::new(Mutex::new(next));
        for i in 0..workers {
            let next = next.clone();
            let thread = std::thread::Builder::new().name(format!("proxy-lookup-{i}"));
            let _ = thread.stack_size(128 * 1024).spawn(move || {
                loop {
                    let job = next.lock().held().recv();
                    let Ok(job) = job else { return };
                    job();
                }
            });
        }
        Self(Mutex::new(Some(jobs)))
    }

    pub(super) fn submit(&self, job: impl FnOnce() + Send + 'static) {
        if let Some(jobs) = &*self.0.lock().held() {
            let _ = jobs.send(Box::new(job));
        }
    }

    pub(super) fn shutdown(&self) {
        self.0.lock().held().take();
    }
}
