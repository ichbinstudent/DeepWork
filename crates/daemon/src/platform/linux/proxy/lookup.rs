//! Bounded blocking worker pool for socket-owner resolution and DNS cache misses.
//!
//! Offloads blocking `NETLINK_SOCK_DIAG` / `/proc/net/tcp{,6}` scans and
//! `getaddrinfo` lookups off the `epoll` reactor threads so slow kernel or
//! resolver calls never stall active connections.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex};

use super::super::epoll::EventFd;
use super::{Shared, owner};

/// Fixed number of blocking lookup worker threads per proxy instance.
pub(super) const LOOKUP_WORKERS: usize = 4;

/// Completed lookup delivered back to the owning reactor.
pub(super) enum LookupResult {
    Owner {
        conn_id: u64,
        uid: Option<u32>,
    },
    Resolve {
        conn_id: u64,
        host: String,
        allowed: bool,
    },
}

/// Per-reactor inbox woken via `eventfd` when a lookup finishes.
pub(super) struct LookupInbox {
    results: Mutex<VecDeque<LookupResult>>,
    wake: Arc<EventFd>,
}

impl LookupInbox {
    pub(super) fn new(wake: Arc<EventFd>) -> Self {
        Self {
            results: Mutex::new(VecDeque::new()),
            wake,
        }
    }

    fn deliver(&self, result: LookupResult) {
        self.results
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(result);
        self.wake.notify();
    }

    pub(super) fn drain_into(&self, out: &mut Vec<LookupResult>) {
        let mut results = self.results.lock().unwrap_or_else(|e| e.into_inner());
        out.extend(results.drain(..));
    }
}

enum LookupJob {
    Owner {
        conn_id: u64,
        peer: SocketAddr,
        dst: SocketAddr,
        reply: Arc<LookupInbox>,
    },
    Resolve {
        conn_id: u64,
        host: String,
        dst_ip: IpAddr,
        shared: Arc<Shared>,
        reply: Arc<LookupInbox>,
    },
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<LookupJob>,
    shutdown: bool,
}

struct PoolInner {
    queue: Mutex<Queue>,
    cv: Condvar,
}

/// Bounded worker pool shared by all reactor threads of a [`super::Proxy`].
pub(super) struct LookupPool {
    inner: Arc<PoolInner>,
}

impl LookupPool {
    pub(super) fn new(workers: usize) -> Self {
        let inner = Arc::new(PoolInner {
            queue: Mutex::new(Queue::default()),
            cv: Condvar::new(),
        });
        for i in 0..workers.max(1) {
            let worker_inner = Arc::clone(&inner);
            let _ = std::thread::Builder::new()
                .name(format!("proxy-lookup-{i}"))
                .stack_size(128 * 1024)
                .spawn(move || worker_loop(worker_inner));
        }
        Self { inner }
    }

    pub(super) fn lookup_owner(
        &self,
        conn_id: u64,
        peer: SocketAddr,
        dst: SocketAddr,
        reply: Arc<LookupInbox>,
    ) {
        self.submit(LookupJob::Owner {
            conn_id,
            peer,
            dst,
            reply,
        });
    }

    pub(super) fn lookup_dns(
        &self,
        conn_id: u64,
        host: String,
        dst_ip: IpAddr,
        shared: Arc<Shared>,
        reply: Arc<LookupInbox>,
    ) {
        self.submit(LookupJob::Resolve {
            conn_id,
            host,
            dst_ip,
            shared,
            reply,
        });
    }

    fn submit(&self, job: LookupJob) {
        let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.shutdown {
            return;
        }
        queue.jobs.push_back(job);
        drop(queue);
        self.inner.cv.notify_one();
    }

    pub(super) fn shutdown(&self) {
        let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.shutdown = true;
        queue.jobs.clear();
        drop(queue);
        self.inner.cv.notify_all();
    }
}

impl Drop for LookupPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(inner: Arc<PoolInner>) {
    loop {
        let job = {
            let mut queue = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if queue.shutdown {
                    return;
                }
                if let Some(job) = queue.jobs.pop_front() {
                    break job;
                }
                queue = inner.cv.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        match job {
            LookupJob::Owner {
                conn_id,
                peer,
                dst,
                reply,
            } => {
                let uid = owner::owner(peer, dst);
                reply.deliver(LookupResult::Owner { conn_id, uid });
            }
            LookupJob::Resolve {
                conn_id,
                host,
                dst_ip,
                shared,
                reply,
            } => {
                let allowed = shared.names.has(&host, dst_ip);
                reply.deliver(LookupResult::Resolve {
                    conn_id,
                    host,
                    allowed,
                });
            }
        }
    }
}
