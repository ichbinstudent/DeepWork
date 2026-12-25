//! Refusing connections with the Windows Filtering Platform.
//!
//! The filters belong to a dynamic session: Windows removes them when it is
//! closed, or when the service ends in whatever way. They apply to
//! connections that are already open too.

use std::net::IpAddr;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWP_ACTION_BLOCK, FWP_BYTE_BLOB, FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0, FWP_MATCH_EQUAL,
    FWP_SECURITY_DESCRIPTOR_TYPE, FWP_UINT8, FWP_UINT16, FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK,
    FWP_V6_ADDR_AND_MASK, FWP_V6_ADDR_MASK, FWPM_CONDITION_ALE_USER_ID, FWPM_CONDITION_IP_PROTOCOL,
    FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT, FWPM_FILTER_CONDITION0,
    FWPM_FILTER0, FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6,
    FWPM_SESSION_FLAG_DYNAMIC, FWPM_SESSION0, FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0,
    FwpmTransactionBegin0, FwpmTransactionCommit0,
};
use windows_sys::Win32::Networking::WinSock::{IPPROTO_TCP, IPPROTO_UDP};
use windows_sys::Win32::Security::GetSecurityDescriptorLength;
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_WINNT;
use windows_sys::core::GUID;

use super::acl::Sd;
use super::session::wide;

/// Everyone signed in at the computer or remotely. Services (such as the
/// one that looks up names for Windows) aren't. The last two rules are for
/// their programs in app containers.
const PEOPLE: &str = "O:SYG:SYD:(A;;CC;;;IU)(A;;CC;;;AC)(A;;CC;;;S-1-15-2-2)";

/// How many addresses one filter gets.
const ADDRESSES: usize = 64;

pub const TCP: u8 = IPPROTO_TCP as u8;
pub const UDP: u8 = IPPROTO_UDP as u8;

/// A network: an address and how many of its first bits count.
pub type Net = (IpAddr, u8);

/// The network `text` stands for: `192.0.2.0/24`, or one address.
pub fn parse_net(text: &str) -> Option<Net> {
    let (ip, bits) = match text.split_once('/') {
        Some((ip, bits)) => (ip, Some(bits.parse().ok()?)),
        None => (text, None),
    };
    let ip: IpAddr = ip.parse().ok()?;
    let all = if ip.is_ipv4() { 32 } else { 128 };
    let bits = bits.unwrap_or(all);
    (bits <= all).then_some((ip, bits))
}

/// Which connections to refuse.
pub struct Refuse<'a> {
    pub to: &'a [Net],
    pub protocols: &'a [u8],
    pub ports: &'a [u16],
    /// Leave services alone.
    pub people_only: bool,
}

/// Filters that are in place until this is dropped.
pub struct Filters(HANDLE);

// SAFETY: the handle isn't tied to a thread.
unsafe impl Send for Filters {}

impl Filters {
    pub fn new(what: &Refuse) -> Result<Self, u32> {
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
        let mut v4 = vec![];
        let mut v6 = vec![];
        for &(ip, bits) in what.to {
            match ip.to_canonical() {
                IpAddr::V4(ip) => v4.push(FWP_V4_ADDR_AND_MASK {
                    // In host byte order.
                    addr: ip.into(),
                    mask: u32::MAX
                        .checked_shl(32 - u32::from(bits.min(32)))
                        .unwrap_or(0),
                }),
                IpAddr::V6(ip) => v6.push(FWP_V6_ADDR_AND_MASK {
                    addr: ip.octets(),
                    prefixLength: bits,
                }),
            }
        }
        for some in v4.chunks_mut(ADDRESSES) {
            let addresses = some
                .iter_mut()
                .map(|net| (FWP_V4_ADDR_MASK, FWP_CONDITION_VALUE0_0 { v4AddrMask: net }))
                .collect();
            filters.add(what, FWPM_LAYER_ALE_AUTH_CONNECT_V4, addresses, &mut name)?;
        }
        for some in v6.chunks_mut(ADDRESSES) {
            let addresses = some
                .iter_mut()
                .map(|net| (FWP_V6_ADDR_MASK, FWP_CONDITION_VALUE0_0 { v6AddrMask: net }))
                .collect();
            filters.add(what, FWPM_LAYER_ALE_AUTH_CONNECT_V6, addresses, &mut name)?;
        }
        // SAFETY: an open engine with a transaction.
        check(unsafe { FwpmTransactionCommit0(filters.0) })?;
        Ok(filters)
    }

    /// Refuse connections to `addresses`, whose pointers must be valid.
    fn add(
        &self,
        what: &Refuse,
        layer: GUID,
        addresses: Vec<(i32, FWP_CONDITION_VALUE0_0)>,
        name: &mut [u16],
    ) -> Result<(), u32> {
        let is = |field, kind, value| FWPM_FILTER_CONDITION0 {
            fieldKey: field,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: kind,
                Anonymous: value,
            },
        };
        // Of several conditions on the same field, one has to hold.
        let mut conditions: Vec<FWPM_FILTER_CONDITION0> = addresses
            .into_iter()
            .map(|(kind, value)| is(FWPM_CONDITION_IP_REMOTE_ADDRESS, kind, value))
            .collect();
        conditions.extend(what.protocols.iter().map(|&protocol| {
            let value = FWP_CONDITION_VALUE0_0 { uint8: protocol };
            is(FWPM_CONDITION_IP_PROTOCOL, FWP_UINT8, value)
        }));
        conditions.extend(what.ports.iter().map(|&port| {
            let value = FWP_CONDITION_VALUE0_0 { uint16: port };
            is(FWPM_CONDITION_IP_REMOTE_PORT, FWP_UINT16, value)
        }));
        let people = if what.people_only {
            Some(Sd::new(PEOPLE).map_err(|e| e.raw_os_error().unwrap_or(0) as u32)?)
        } else {
            None
        };
        let mut blob = people.as_ref().map(|sd| FWP_BYTE_BLOB {
            // SAFETY: a valid security descriptor.
            size: unsafe { GetSecurityDescriptorLength(sd.as_ptr()) },
            data: sd.as_ptr().cast(),
        });
        if let Some(blob) = &mut blob {
            let value = FWP_CONDITION_VALUE0_0 { sd: blob };
            conditions.push(is(
                FWPM_CONDITION_ALE_USER_ID,
                FWP_SECURITY_DESCRIPTOR_TYPE,
                value,
            ));
        }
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
