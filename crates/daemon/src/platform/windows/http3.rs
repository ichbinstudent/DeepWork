//! Ending open HTTP/3 connections. They run over UDP, where Windows knows no
//! connections that could be closed. Instead, the Windows Filtering Platform
//! refuses UDP to port 443 of the given addresses for a while, for
//! connections that are already open too, and browsers go back to HTTPS over
//! TCP.
//!
//! The filters belong to a dynamic session: Windows removes them when it is
//! closed, or when the service ends in whatever way.

use std::net::IpAddr;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWP_ACTION_BLOCK, FWP_BYTE_ARRAY16, FWP_BYTE_ARRAY16_TYPE, FWP_CONDITION_VALUE0,
    FWP_CONDITION_VALUE0_0, FWP_MATCH_EQUAL, FWP_UINT8, FWP_UINT16, FWP_UINT32,
    FWPM_CONDITION_IP_PROTOCOL, FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT,
    FWPM_FILTER_CONDITION0, FWPM_FILTER0, FWPM_LAYER_ALE_AUTH_CONNECT_V4,
    FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_SESSION_FLAG_DYNAMIC, FWPM_SESSION0, FwpmEngineClose0,
    FwpmEngineOpen0, FwpmFilterAdd0, FwpmTransactionBegin0, FwpmTransactionCommit0,
};
use windows_sys::Win32::Networking::WinSock::IPPROTO_UDP;
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_WINNT;

use super::session::wide;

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
    let filters = match Filters::new(ips) {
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

/// An open filter engine session with its filters.
struct Filters(HANDLE);

// SAFETY: the handle isn't tied to a thread.
unsafe impl Send for Filters {}

impl Filters {
    fn new(ips: &[IpAddr]) -> Result<Self, u32> {
        let mut name = wide("DeepWork");
        // SAFETY: all-zero is a valid FWPM_SESSION0.
        let mut session: FWPM_SESSION0 = unsafe { std::mem::zeroed() };
        session.displayData.name = name.as_mut_ptr();
        session.flags = FWPM_SESSION_FLAG_DYNAMIC;
        let mut engine: HANDLE = null_mut();
        // SAFETY: a valid session and out pointer.
        check(unsafe {
            FwpmEngineOpen0(null(), RPC_C_AUTHN_WINNT, null(), &session, &mut engine)
        })?;
        let filters = Filters(engine);
        // SAFETY: an open engine. Closing it undoes an unfinished transaction.
        check(unsafe { FwpmTransactionBegin0(filters.0, 0) })?;
        for ip in ips {
            filters.add(ip.to_canonical(), &mut name)?;
        }
        // SAFETY: an open engine with a transaction.
        check(unsafe { FwpmTransactionCommit0(filters.0) })?;
        Ok(filters)
    }

    /// Refuse UDP to port 443 of `ip`.
    fn add(&self, ip: IpAddr, name: &mut [u16]) -> Result<(), u32> {
        let mut v6 = FWP_BYTE_ARRAY16 {
            byteArray16: [0; 16],
        };
        let (layer, kind, address) = match ip {
            IpAddr::V4(ip) => (
                FWPM_LAYER_ALE_AUTH_CONNECT_V4,
                FWP_UINT32,
                // In host byte order.
                FWP_CONDITION_VALUE0_0 { uint32: ip.into() },
            ),
            IpAddr::V6(ip) => {
                v6.byteArray16 = ip.octets();
                (
                    FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                    FWP_BYTE_ARRAY16_TYPE,
                    FWP_CONDITION_VALUE0_0 {
                        byteArray16: &mut v6,
                    },
                )
            }
        };
        let is = |field, kind, value| FWPM_FILTER_CONDITION0 {
            fieldKey: field,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: kind,
                Anonymous: value,
            },
        };
        let mut conditions = [
            is(FWPM_CONDITION_IP_REMOTE_ADDRESS, kind, address),
            is(
                FWPM_CONDITION_IP_PROTOCOL,
                FWP_UINT8,
                FWP_CONDITION_VALUE0_0 {
                    uint8: IPPROTO_UDP as u8,
                },
            ),
            is(
                FWPM_CONDITION_IP_REMOTE_PORT,
                FWP_UINT16,
                FWP_CONDITION_VALUE0_0 { uint16: 443 },
            ),
        ];
        // SAFETY: all-zero is a valid FWPM_FILTER0: the default sublayer and
        // an automatic weight.
        let mut filter: FWPM_FILTER0 = unsafe { std::mem::zeroed() };
        filter.displayData.name = name.as_mut_ptr();
        filter.layerKey = layer;
        filter.numFilterConditions = conditions.len() as u32;
        filter.filterCondition = conditions.as_mut_ptr();
        filter.action.r#type = FWP_ACTION_BLOCK;
        // SAFETY: an open engine and a filter whose pointers outlive the call.
        check(unsafe { FwpmFilterAdd0(self.0, &filter, null_mut(), null_mut()) })
    }
}

impl Drop for Filters {
    fn drop(&mut self) {
        // SAFETY: we own this open engine handle.
        unsafe { FwpmEngineClose0(self.0) };
    }
}

fn check(result: u32) -> Result<(), u32> {
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(result)
    }
}

#[cfg(test)]
mod tests;
