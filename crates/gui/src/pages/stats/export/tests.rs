use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use deepwork_core::protocol::{DayStats, Stats};
use gtk::{gio, glib};

use super::format_and_write_export_async;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_file_path(name: &str) -> std::path::PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "deepwork-stats-export-test-{}-{n}-{name}",
        std::process::id()
    ))
}

#[test]
fn format_and_write_export_async_writes_400_day_stats_json_off_main_thread() {
    let mut stats: Stats = BTreeMap::new();
    for i in 0..400 {
        let key = format!("2025-{:02}-{:02}", (i / 30) % 12 + 1, (i % 28) + 1);
        stats.insert(
            format!("{key}-{i:03}"),
            DayStats {
                focus_seconds: f64::from(i) * 60.0,
                blocked_apps: i,
                blocked_websites: i * 2,
                ..DayStats::default()
            },
        );
    }

    let path = temp_file_path("stats-400.json");
    let file = gio::File::for_path(&path);
    let ctx = glib::MainContext::new();
    let msg = ctx
        .with_thread_default(|| {
            ctx.block_on(format_and_write_export_async(
                &file,
                "deepwork-stats.json",
                move || crate::pages::stats::format_stats_json(&stats),
            ))
        })
        .expect("thread-default MainContext")
        .expect("400-day stats export should succeed");

    let written = fs::read_to_string(&path).expect("read written stats json");
    let _ = fs::remove_file(&path);

    let parsed: Stats = serde_json::from_str(&written).expect("valid exported stats JSON");
    assert_eq!(parsed.len(), 400);
    assert!(
        msg.starts_with("Exported statistics to "),
        "unexpected toast message: {msg}"
    );
}
