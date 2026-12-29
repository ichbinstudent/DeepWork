//! Refusing lookups of blocked names in Windows
//! ([`NetGuard::hide_names`](crate::platform::NetGuard::hide_names)).
//!
//! Rules of the Name Resolution Policy Table say which server to ask about a
//! name. Ours name one that doesn't exist, so those lookups fail at once.
//! The hosts file comes before the rules. A company's policy can bring its
//! own table, which turns this one off.

use std::io;

use windows_sys::Win32::System::Registry::{HKEY, REG_MULTI_SZ, RegSetValueExW};

use super::chromium::{Key, check};
use super::win32::wide;
use crate::hosts::MAX_MAIN_NAMES;

/// Where the table is (in `HKEY_LOCAL_MACHINE`), one key per rule.
pub const TABLE: &str = r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig";

/// The most Windows takes in one rule.
const NAMES: usize = 50;
const RULES: usize = MAX_MAIN_NAMES.div_ceil(NAMES);

/// Windows can't send anything to this address.
const NO_SERVER: &str = "0.0.0.0";
/// The rule says which server to ask, and nothing else.
const SERVER_ONLY: u32 = 8;

fn rule_key(rule: usize) -> String {
    format!("{{DEE9B10C-5C1B-4F0E-9A57-{rule:012X}}}")
}

/// Hide exactly these names (and nothing if there are none) in the table
/// below `root`.
pub fn hide(root: HKEY, table: &str, names: &[String]) -> io::Result<()> {
    let mut rules = names.chunks(NAMES);
    let table = match Key::open(root, table, true) {
        Some(key) => key,
        None if names.is_empty() => return Ok(()),
        None => Key::create(root, table)?,
    };
    for rule in 0..RULES {
        let path = rule_key(rule);
        match rules.next() {
            Some(names) => {
                let key = Key::create(table.handle(), &path)?;
                key.set_dword("Version", 1)?;
                set_multi_sz(&key, "Name", names)?;
                key.set_sz("GenericDNSServers", NO_SERVER)?;
                // Last: without it, a rule doesn't count yet.
                key.set_dword("ConfigOptions", SERVER_ONLY)?;
            }
            None => {
                table.delete_tree(&path);
            }
        }
    }
    Ok(())
}

fn set_multi_sz(key: &Key, name: &str, texts: &[String]) -> io::Result<()> {
    let mut data: Vec<u16> = texts.iter().flat_map(|text| wide(text)).collect();
    data.push(0);
    // SAFETY: `data` holds NUL-terminated UTF-16 strings and a final NUL.
    check(unsafe {
        RegSetValueExW(
            key.handle(),
            wide(name).as_ptr(),
            0,
            REG_MULTI_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    })
}

#[cfg(test)]
mod tests;
