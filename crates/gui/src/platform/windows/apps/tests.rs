use std::time::{Duration, Instant};

use super::*;
use crate::platform::app_cache::{AppCache, CACHE_TTL};

fn sample_start_app(name: &str, rule: &str, with_icon: bool) -> StartApp {
    StartApp {
        name: name.to_string(),
        rules: vec![rule.to_string()],
        icon: with_icon.then(|| vec![0u8; ICON * ICON * 4]),
    }
}

#[test]
fn windows_app_cache_guards_refreshes_within_ttl() {
    let mut cache: AppCache<StartApp> = AppCache::new();
    let t0 = Instant::now();

    assert!(!cache.is_cached());
    assert!(cache.get_cached(t0, CACHE_TTL).is_none());

    assert!(cache.begin_refresh(t0, CACHE_TTL));
    assert!(!cache.begin_refresh(t0, CACHE_TTL));

    cache.store(vec![sample_start_app("Firefox", "firefox", true)], t0);
    assert!(cache.is_cached());

    // Fresh within 30s TTL: returns cached entries without starting another refresh.
    let (entries, stale) = cache
        .get_cached(t0 + Duration::from_secs(15), CACHE_TTL)
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert!(!stale);
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(15), CACHE_TTL));

    // Stale after 30s TTL: returns cached entries marked stale and allows one refresh.
    let (entries, stale) = cache
        .get_cached(t0 + Duration::from_secs(31), CACHE_TTL)
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert!(stale);
    assert!(cache.begin_refresh(t0 + Duration::from_secs(31), CACHE_TTL));
    assert!(!cache.begin_refresh(t0 + Duration::from_secs(31), CACHE_TTL));
}

#[test]
fn resolve_installed_defers_memory_texture_until_icon_requested() {
    let scanned = vec![
        sample_start_app("Firefox", "firefox", true),
        sample_start_app("Notepad", "notepad", false),
    ];
    let entries = resolve_installed(scanned);
    assert_eq!(entries.len(), 2);

    // Neither entry eagerly builds a gdk::MemoryTexture during resolve_installed().
    assert!(!entries[0].icon.is_resolved());
    assert!(!entries[1].icon.is_resolved());

    // Requesting icon() resolves only that entry.
    assert!(entries[0].icon().is_some());
    assert!(entries[0].icon.is_resolved());
    assert!(!entries[1].icon.is_resolved());

    // Entry without pixel data resolves to None on demand.
    assert!(entries[1].icon().is_none());
    assert!(entries[1].icon.is_resolved());
}
