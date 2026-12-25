//! Ending open HTTP/3 connections. They run over UDP, where Windows knows no
//! connections that could be closed. Instead, UDP to port 443 of the given
//! addresses is refused for a while ([`wfp`](super::wfp)), and browsers go
//! back to HTTPS over TCP.

use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::wfp::{Filters, Net, Refuse, UDP};

/// How long [`refuse`] lasts: longer than the time between two rounds of
/// cutting connections, each of which starts it again.
const REFUSED: Duration = Duration::from_secs(45);

/// The filters in place, and until when.
static HELD: Mutex<Option<(Filters, Instant)>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<(Filters, Instant)>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// End open HTTP/3 connections to these addresses by refusing them for a
/// moment ([`REFUSED`]).
pub fn refuse(ips: &[IpAddr]) {
    let to: Vec<Net> = ips.iter().map(|&ip| (ip, 128)).collect();
    let filters = Filters::new(&Refuse {
        to: &to,
        protocols: &[UDP],
        ports: &[443],
        people_only: false,
    });
    let filters = match filters {
        Ok(filters) => filters,
        Err(e) => {
            eprintln!("deepwork: cannot end open HTTP/3 connections (error {e:#x})");
            return;
        }
    };
    let earlier = held().replace((filters, Instant::now() + REFUSED));
    if earlier.is_none() {
        std::thread::spawn(release_when_due);
    }
}

/// Take back [`refuse`] before its time is up.
pub fn allow() {
    held().take();
}

fn release_when_due() {
    loop {
        let mut held = held();
        let Some((_, until)) = &*held else { return };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            held.take();
            return;
        }
        drop(held);
        std::thread::sleep(left);
    }
}
