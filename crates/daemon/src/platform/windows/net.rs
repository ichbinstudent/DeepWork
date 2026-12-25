//! Refusing lookups that go around the hosts file, as a [`NetGuard`]: those
//! that Windows sends to DNS servers ([`names`]), and those that programs
//! send to encrypted DNS servers. A browser that already runs only learns at
//! its next start that it shouldn't ask there, or not at all.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use deepwork_core::doh::{DOH_IPV4, DOH_IPV6};
use deepwork_core::protocol::NetStatus;

use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use super::names;
use super::wfp::{Filters, Net, Refuse, TCP, UDP, parse_net};
use crate::platform::{NetGuard, NetWant};
use crate::webfilter::{BlockMeta, WebRules};

/// HTTPS, and DNS over TLS or QUIC. Plain DNS keeps working.
const PORTS: [u16; 2] = [443, 853];

const RETRY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct WindowsNet {
    filters: Option<Filters>,
    /// What went wrong, and when.
    error: Option<(String, Instant)>,
    /// Whether [`names`] hides any, once that is known.
    hidden: Option<bool>,
}

impl NetGuard for WindowsNet {
    fn supported(&self) -> NetWant {
        NetWant {
            doh: true,
            ..NetWant::default()
        }
    }

    fn apply(&mut self, want: NetWant) {
        if !want.doh {
            self.filters = None;
            self.error = None;
            return;
        }
        let waits = |(_, at): &(String, Instant)| at.elapsed() < RETRY;
        if self.filters.is_some() || self.error.as_ref().is_some_and(waits) {
            return;
        }
        let refused = Filters::new(&Refuse {
            to: &servers(),
            protocols: &[TCP, UDP],
            ports: &PORTS,
            people_only: true,
        });
        match refused {
            Ok(filters) => {
                self.filters = Some(filters);
                self.error = None;
            }
            Err(e) => {
                let text = format!("Firewall rules could not be applied: error {e:#x}");
                eprintln!("deepwork: firewall update failed: error {e:#x}");
                self.error = Some((text, Instant::now()));
            }
        }
    }

    fn set_blocked(&mut self, _rules: WebRules, _meta: HashMap<String, BlockMeta>) {}

    fn hide_names(&mut self, names: Vec<String>) {
        if names.is_empty() && self.hidden == Some(false) {
            return;
        }
        self.hidden = match names::hide(HKEY_LOCAL_MACHINE, names::TABLE, &names) {
            Ok(()) => Some(!names.is_empty()),
            Err(e) => {
                eprintln!("deepwork: cannot refuse lookups of blocked websites: {e}");
                None
            }
        };
    }

    fn status(&self) -> NetStatus {
        NetStatus {
            firewall_available: true,
            doh_blocked: self.filters.is_some(),
            error: self.error.as_ref().map(|(text, _)| text.clone()),
            ..NetStatus::default()
        }
    }

    fn cleanup(&mut self) {
        self.apply(NetWant::default());
        self.hide_names(vec![]);
    }
}

fn servers() -> Vec<Net> {
    DOH_IPV4
        .iter()
        .chain(DOH_IPV6)
        .filter_map(|text| parse_net(text))
        .collect()
}

#[cfg(test)]
mod tests;
