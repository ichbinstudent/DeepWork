use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use super::*;

#[test]
fn cold_cache_returns_none_without_blocking() {
    let cache: SyncedAppCache<String> = SyncedAppCache::new();
    let stale_triggered = AtomicBool::new(false);

    assert!(!cache.is_cached());
    assert!(
        cache
            .cached_installed(|| stale_triggered.store(true, Ordering::SeqCst))
            .is_none()
    );
    assert!(!stale_triggered.load(Ordering::SeqCst));
}

#[test]
fn ttl_guards_refresh_and_marks_stale_entries() {
    let mut cache: AppCache<String> = AppCache::new();
    let ttl = Duration::from_secs(30);
    let t0 = Instant::now();

    assert!(!cache.is_cached());
    assert!(cache.get_cached(t0, ttl).is_none());

    // First refresh is allowed; a concurrent second refresh is rejected.
    assert!(cache.begin_refresh(t0, ttl));
    assert!(!cache.begin_refresh(t0, ttl));

    cache.store(vec!["Firefox".into()], t0);
    assert!(cache.is_cached());

    // Within TTL: fresh and no refresh allowed.
    let (entries, stale) = cache.get_cached(t0 + Duration::from_secs(29), ttl).unwrap();
    assert_eq!(entries, vec!["Firefox"]);
    assert!(!stale);
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(29), ttl));

    // At/after TTL: returns cached entries marked stale and allows a single refresh.
    let (entries, stale) = cache.get_cached(t0 + Duration::from_secs(30), ttl).unwrap();
    assert_eq!(entries, vec!["Firefox"]);
    assert!(stale);
    assert!(cache.begin_refresh(t0 + Duration::from_secs(30), ttl));
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(30), ttl));
}

#[test]
fn concurrent_preload_and_scan_never_overlap() {
    let cache: &'static SyncedAppCache<String> = Box::leak(Box::new(SyncedAppCache::new()));
    let active_scans = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    let total_scans = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));

    // Start a background preload and pause inside the scan.
    {
        let active = active_scans.clone();
        let max_c = max_concurrent.clone();
        let total = total_scans.clone();
        let started = started.clone();
        let release = release.clone();
        cache.preload(move || {
            let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_c.fetch_max(cur, Ordering::SeqCst);
            total.fetch_add(1, Ordering::SeqCst);
            started.wait();
            release.wait();
            active.fetch_sub(1, Ordering::SeqCst);
            vec!["AppA".into(), "AppB".into()]
        });
    }

    // Wait until preload is actively scanning.
    started.wait();

    // Non-blocking cached_installed returns None immediately while preload is in flight.
    assert!(cache.cached_installed(|| {}).is_none());

    // A second preload while scanning is ignored.
    let extra_preload_ran = Arc::new(AtomicBool::new(false));
    {
        let flag = extra_preload_ran.clone();
        cache.preload(move || {
            flag.store(true, Ordering::SeqCst);
            vec![]
        });
    }

    // A concurrent scan_installed waits for the in-flight preload instead of scanning again.
    let scan_fallback_ran = Arc::new(AtomicBool::new(false));
    let waiter = {
        let flag = scan_fallback_ran.clone();
        std::thread::spawn(move || {
            cache.scan_installed(
                || {
                    flag.store(true, Ordering::SeqCst);
                    vec!["Fallback".into()]
                },
                || {},
            )
        })
    };

    // Let preload finish.
    release.wait();

    let result = waiter.join().unwrap();
    assert_eq!(result, vec!["AppA", "AppB"]);
    assert_eq!(total_scans.load(Ordering::SeqCst), 1);
    assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
    assert!(!extra_preload_ran.load(Ordering::SeqCst));
    assert!(!scan_fallback_ran.load(Ordering::SeqCst));

    // Subsequent cached_installed hits immediately without triggering stale refresh.
    let stale_called = AtomicBool::new(false);
    let cached = cache
        .cached_installed(|| stale_called.store(true, Ordering::SeqCst))
        .unwrap();
    assert_eq!(cached, vec!["AppA", "AppB"]);
    assert!(!stale_called.load(Ordering::SeqCst));
}
