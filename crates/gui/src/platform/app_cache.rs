//! Shared TTL cache state machine for installed-app discovery on Linux and Windows.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// How long cached installed-app entries stay fresh before a background
/// refresh is triggered on the next read.
pub(crate) const CACHE_TTL: Duration = Duration::from_secs(30);

pub(crate) struct AppCache<T> {
    entries: Option<Vec<T>>,
    updated_at: Option<Instant>,
    refreshing: bool,
}

impl<T> AppCache<T> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: None,
            updated_at: None,
            refreshing: false,
        }
    }

    pub(crate) fn is_cached(&self) -> bool {
        self.entries.is_some()
    }

    pub(crate) fn is_fresh(&self, now: Instant, ttl: Duration) -> bool {
        self.entries.is_some()
            && self
                .updated_at
                .is_some_and(|t| now.saturating_duration_since(t) < ttl)
    }

    pub(crate) fn store(&mut self, entries: Vec<T>, now: Instant) {
        self.entries = Some(entries);
        self.updated_at = Some(now);
        self.refreshing = false;
    }

    /// Begin a background refresh if one is not already running and the cache
    /// is empty or stale. Returns `true` if the caller should spawn the worker.
    pub(crate) fn begin_refresh(&mut self, now: Instant, ttl: Duration) -> bool {
        if self.refreshing || self.is_fresh(now, ttl) {
            return false;
        }
        self.refreshing = true;
        true
    }
}

impl<T: Clone> AppCache<T> {
    pub(crate) fn get_cached(&self, now: Instant, ttl: Duration) -> Option<(Vec<T>, bool)> {
        let entries = self.entries.as_ref()?;
        let stale = !self.is_fresh(now, ttl);
        Some((entries.clone(), stale))
    }
}

/// Thread-safe installed-app cache coordinating `preload()`, non-blocking
/// `cached_installed()`, and blocking `scan_installed()` without overlapping scans.
pub(crate) struct SyncedAppCache<T> {
    state: Mutex<AppCache<T>>,
    ready: Condvar,
}

struct RefreshGuard<'a, T> {
    cache: &'a SyncedAppCache<T>,
    completed: bool,
}

impl<T> RefreshGuard<'_, T> {
    fn finish(mut self, entries: Vec<T>, now: Instant) {
        let mut guard = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.store(entries, now);
        self.completed = true;
        self.cache.ready.notify_all();
    }
}

impl<T> Drop for RefreshGuard<'_, T> {
    fn drop(&mut self) {
        if !self.completed {
            let mut guard = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.refreshing = false;
            self.cache.ready.notify_all();
        }
    }
}

impl<T> SyncedAppCache<T> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(AppCache::new()),
            ready: Condvar::new(),
        }
    }

    pub(crate) fn is_cached(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_cached()
    }
}

impl<T: Clone + Send + 'static> SyncedAppCache<T> {
    /// Start reading installed apps on a background thread if no scan is running
    /// and the cache is empty or stale.
    pub(crate) fn preload(&'static self, scan: impl FnOnce() -> Vec<T> + Send + 'static) {
        let should_spawn = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.begin_refresh(Instant::now(), CACHE_TTL)
        };
        if !should_spawn {
            return;
        }
        std::thread::spawn(move || {
            let refresh_guard = RefreshGuard {
                cache: self,
                completed: false,
            };
            let apps = scan();
            refresh_guard.finish(apps, Instant::now());
        });
    }
}

impl<T: Clone> SyncedAppCache<T> {
    /// Return cached installed apps without blocking if populated (triggering
    /// `on_stale` if the cache is older than [`CACHE_TTL`]), or `None` when cold.
    pub(crate) fn cached_installed(&self, on_stale: impl FnOnce()) -> Option<Vec<T>> {
        let cached = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.get_cached(Instant::now(), CACHE_TTL)
        };
        let (entries, stale) = cached?;
        if stale {
            on_stale();
        }
        Some(entries)
    }

    /// Return cached installed apps (triggering `on_stale` if stale), wait for an
    /// in-flight refresh if one is already running, or run `scan` once and store it.
    pub(crate) fn scan_installed(
        &self,
        scan: impl FnOnce() -> Vec<T>,
        on_stale: impl FnOnce(),
    ) -> Vec<T> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((entries, stale)) = guard.get_cached(Instant::now(), CACHE_TTL) {
                drop(guard);
                if stale {
                    on_stale();
                }
                return entries;
            }
            if guard.refreshing {
                guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            guard.refreshing = true;
            drop(guard);
            let refresh_guard = RefreshGuard {
                cache: self,
                completed: false,
            };
            let entries = scan();
            refresh_guard.finish(entries.clone(), Instant::now());
            return entries;
        }
    }
}
