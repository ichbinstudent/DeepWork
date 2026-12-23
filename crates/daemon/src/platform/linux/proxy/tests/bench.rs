//! Before-and-after benchmark harness for concurrent loopback relays.
//!
//! Run with:
//! `ulimit -n 4096 && cargo test -p deepwork-daemon --release --locked -- platform::linux::proxy::tests::bench::benchmark_1000_relays --ignored --nocapture`

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::reactor::{IncomingConn, ReactorTimeouts, TestReactorPool};
use super::super::*;
use super::LOCAL;

fn read_proc_status_kb(field: &str) -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    0
}

fn total_voluntary_ctxt_switches() -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir("/proc/self/task") else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("status");
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                if let Some(v) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    total += v;
                }
                break;
            }
        }
    }
    total
}

fn measure_latency_p95(browsers: &[TcpStream], servers: &[TcpStream], count: usize) -> Duration {
    let mut latencies = Vec::with_capacity(count);
    let mut buf = [0u8; 16];
    for i in 0..count {
        let t0 = Instant::now();
        (&browsers[i]).write_all(b"ping-bench-01234").unwrap();
        (&servers[i]).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping-bench-01234");
        (&servers[i]).write_all(b"pong-bench-56789").unwrap();
        (&browsers[i]).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"pong-bench-56789");
        latencies.push(t0.elapsed());
    }
    latencies.sort_unstable();
    let idx = ((latencies.len() as f64) * 0.95).ceil() as usize;
    latencies[idx.saturating_sub(1).min(latencies.len() - 1)]
}

#[test]
#[ignore]
fn benchmark_1000_relays() {
    const N: usize = 1000;
    let shared = Arc::new(Shared::new(vec![], 4096));

    let base_threads = read_proc_status_kb("Threads:");
    let base_rss_kb = read_proc_status_kb("VmRSS:");

    let pool = TestReactorPool::start(shared.clone(), 4, ReactorTimeouts::default()).unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();

    let mut browsers = Vec::with_capacity(N);
    let mut servers = Vec::with_capacity(N);

    for _ in 0..N {
        let browser = TcpStream::connect(addr).unwrap();
        let (client, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        browser.set_nodelay(true).ok();
        server.set_nodelay(true).ok();
        pool.submit(IncomingConn::Relay {
            client,
            upstream,
            gate: None,
            dst_ip: LOCAL,
            hosts: vec!["bench.example".into()],
        });
        browsers.push(browser);
        servers.push(server);
    }

    // Warm up every relay so all connections are active and registered in epoll.
    let p95_100 = measure_latency_p95(&browsers, &servers, 100);
    let p95_1000 = measure_latency_p95(&browsers, &servers, N);

    let active_threads = read_proc_status_kb("Threads:");
    let active_rss_kb = read_proc_status_kb("VmRSS:");

    // Observe idle wakeups over 35s (> 30s baseline POLL interval).
    std::thread::sleep(Duration::from_secs(1));
    let switches_before = total_voluntary_ctxt_switches();
    let t_idle = Instant::now();
    std::thread::sleep(Duration::from_secs(35));
    let idle_secs = t_idle.elapsed().as_secs_f64();
    let switches_after = total_voluntary_ctxt_switches();
    let wakeups_per_sec = switches_after.saturating_sub(switches_before) as f64 / idle_secs;

    println!("=== BENCHMARK AFTER (1000 concurrent epoll relays) ===");
    println!(
        "base_threads={base_threads} active_threads={active_threads} delta_threads={}",
        active_threads.saturating_sub(base_threads)
    );
    println!(
        "base_rss_kb={base_rss_kb} active_rss_kb={active_rss_kb} delta_rss_kb={}",
        active_rss_kb.saturating_sub(base_rss_kb)
    );
    println!(
        "idle_voluntary_ctxt_switches={} over {:.2}s => {:.2} wakeups/sec",
        switches_after.saturating_sub(switches_before),
        idle_secs,
        wakeups_per_sec
    );
    println!("p95_rtt_100={:?} p95_rtt_1000={:?}", p95_100, p95_1000);

    // Tear down all connections.
    for b in &browsers {
        let _ = b.shutdown(Shutdown::Both);
    }
    for s in &servers {
        let _ = s.shutdown(Shutdown::Both);
    }
    pool.shutdown();
}
