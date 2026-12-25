//! nftables rules for encrypted-DNS blocking and HTTPS filtering, for
//! refusing lookups of blocked names, and for ending open HTTP/3 connections.
//!
//! Protections live in one table, `inet deepwork`, which is replaced
//! atomically and deleted when nothing needs it. So is
//! `inet deepwork_names`, which refuses lookups ([`hide_names`]).
//! `inet deepwork_cut` only exists for a moment after a block started
//! ([`refuse_http3`]). Only processes of regular users (uid >= `uid_min`) are
//! affected, so system services such as systemd-resolved (including DNS over
//! TLS configured there) keep working.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use deepwork_core::doh::{DOH_IPV4, DOH_IPV6};
use serde_json::Value;

use super::cmd;
use super::proxy::MARK;
use crate::platform::NetWant;

/// Upper bound on any single `nft` subprocess invocation.
const NFT_TIMEOUT: Duration = Duration::from_secs(5);

pub const TABLE: &str = "deepwork";

const CUT_TABLE: &str = "deepwork_cut";

const NAMES_TABLE: &str = "deepwork_names";

/// The most bytes nft compares at once.
const LONGEST_NAME: usize = 64;

/// How long [`refuse_http3`] lasts: longer than the time between two rounds
/// of cutting connections, each of which starts it again.
const HTTP3_REFUSED: Duration = Duration::from_secs(45);

/// Interface types of VPN and tunnel devices: `none` (0xfffe) covers tun
/// devices (OpenVPN, Tailscale, most VPN apps) and WireGuard; the others are
/// IP-in-IP and GRE tunnels. nft has no name for GRE over IPv6 (0x337,
/// `ARPHRD_IP6GRE`). Ethernet, Wi-Fi, PPP and loopback stay open.
const TUNNEL_TYPES: &str = "0xfffe, ipip, ipip6, ipgre, 0x337, sit";

#[derive(Debug, Clone)]
pub struct Config {
    pub uid_min: u32,
    /// Where the web filter listens. `None`: it isn't running, so web
    /// traffic that should be filtered is refused instead of let through.
    pub filter: Option<FilterPorts>,
}

/// Ports of the web filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterPorts {
    /// HTTPS and HTTP on 127.0.0.1.
    pub v4: (u16, u16),
    /// HTTPS and HTTP on ::1; `None` without IPv6, and then IPv6 web
    /// traffic is refused while filtering.
    pub v6: Option<(u16, u16)>,
}

pub fn ruleset(cfg: &Config, want: NetWant) -> String {
    let skip_system = if cfg.uid_min > 0 {
        format!("        meta skuid < {} return\n", cfg.uid_min)
    } else {
        String::new()
    };
    let mut s = String::new();
    // Create-then-delete makes the replacement atomic and idempotent.
    s.push_str(&format!(
        "table inet {TABLE} {{}}\ndelete table inet {TABLE}\ntable inet {TABLE} {{\n"
    ));
    if want.doh {
        s.push_str(&format!(
            "    set doh4 {{\n        type ipv4_addr; flags interval\n        elements = {{ {} }}\n    }}\n",
            DOH_IPV4.join(", ")
        ));
        s.push_str(&format!(
            "    set doh6 {{\n        type ipv6_addr; flags interval\n        elements = {{ {} }}\n    }}\n",
            DOH_IPV6.join(", ")
        ));
    }
    // Runs before NAT (priority -150 < dstnat -100) so it sees the real destination.
    s.push_str(
        "    chain guard {\n        type filter hook output priority -150; policy accept;\n",
    );
    s.push_str(&format!("        meta mark {MARK:#x} return\n"));
    s.push_str(&skip_system);
    if want.tunnels {
        s.push_str(&format!(
            "        meta oiftype {{ {TUNNEL_TYPES} }} reject\n"
        ));
    }
    if want.doh {
        s.push_str(
            "        ip daddr @doh4 meta l4proto { tcp, udp } th dport { 443, 853 } reject\n",
        );
        s.push_str(
            "        ip6 daddr @doh6 meta l4proto { tcp, udp } th dport { 443, 853 } reject\n",
        );
    }
    if want.filter {
        // HTTP/3 can't be filtered by name here; browsers fall back to TCP.
        s.push_str("        udp dport 443 reject\n");
        // Web traffic the filter can't take is refused, never let through.
        let refuse4 =
            "        ip daddr != 127.0.0.0/8 tcp dport { 80, 443 } reject with tcp reset\n";
        let refuse6 = "        ip6 daddr != ::1 tcp dport { 80, 443 } reject with tcp reset\n";
        match cfg.filter {
            None => {
                s.push_str(refuse4);
                s.push_str(refuse6);
            }
            Some(FilterPorts { v6: None, .. }) => s.push_str(refuse6),
            Some(_) => {}
        }
    }
    s.push_str("    }\n");
    if want.filter
        && let Some(ports) = cfg.filter
    {
        s.push_str("    chain web_redirect {\n        type nat hook output priority dstnat; policy accept;\n");
        s.push_str(&format!("        meta mark {MARK:#x} return\n"));
        s.push_str(&skip_system);
        s.push_str("        ip daddr 127.0.0.0/8 return\n        ip6 daddr ::1 return\n");
        let families = [("ipv4", Some(ports.v4)), ("ipv6", ports.v6)];
        for (family, ports) in families {
            if let Some((tls, http)) = ports {
                s.push_str(&format!(
                    "        meta nfproto {family} tcp dport 443 redirect to :{tls}\n"
                ));
                s.push_str(&format!(
                    "        meta nfproto {family} tcp dport 80 redirect to :{http}\n"
                ));
            }
        }
        s.push_str("    }\n");
    }
    s.push_str("}\n");
    s
}

fn run_nft(input: Option<&str>, args: &[&str], capture_stdout: bool) -> Result<String, String> {
    let out = cmd::run_with_timeout(
        "nft",
        args,
        input.map(str::as_bytes),
        capture_stdout,
        true,
        NFT_TIMEOUT,
    )?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn nft_output(input: Option<&str>, args: &[&str]) -> Result<String, String> {
    run_nft(input, args, true)
}

fn nft(input: Option<&str>, args: &[&str]) -> Result<(), String> {
    run_nft(input, args, false).map(|_| ())
}

pub fn available() -> bool {
    nft(None, &["--version"]).is_ok()
}

pub fn apply(cfg: &Config, want: NetWant) -> Result<(), String> {
    if want.any() {
        nft(Some(&ruleset(cfg, want)), &["-f", "-"])
    } else {
        remove();
        Ok(())
    }
}

pub fn remove() {
    let _ = nft(None, &["delete", "table", "inet", TABLE]);
}

/// `name` the way DNS queries write it: the length of each part before it,
/// and a zero at the end.
fn dns_name(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 2);
    for part in name.split('.') {
        out.push(part.len() as u8);
        out.extend(part.as_bytes());
    }
    out.push(0);
    out
}

pub fn names_ruleset(names: &[String], uid_min: u32) -> String {
    let mut by_length: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for name in names {
        let name = dns_name(name);
        if name.len() <= LONGEST_NAME {
            let hex = name.iter().map(|byte| format!("{byte:02x}")).collect();
            by_length.entry(name.len()).or_default().push(hex);
        }
    }
    let mut s = format!(
        "table inet {NAMES_TABLE} {{}}\ndelete table inet {NAMES_TABLE}\ntable inet {NAMES_TABLE} {{\n"
    );
    // The name comes after the headers of UDP (8 bytes) and DNS (12 bytes).
    let field = |length: usize| format!("@th,160,{}", length * 8);
    for (length, names) in &by_length {
        s.push_str(&format!(
            "    set names{length} {{\n        typeof {}\n        elements = {{ 0x{} }}\n    }}\n",
            field(*length),
            names.join(", 0x")
        ));
    }
    s.push_str("    chain lookups {\n        type filter hook output priority -150; policy accept;\n        udp dport != 53 return\n");
    if uid_min > 0 {
        s.push_str(&format!("        meta skuid < {uid_min} return\n"));
    }
    for length in by_length.keys() {
        s.push_str(&format!(
            "        {} @names{length} reject\n",
            field(*length)
        ));
    }
    s.push_str("    }\n}\n");
    s
}

/// Refuse people's DNS queries for exactly these names, whichever server
/// they go to.
pub fn hide_names(names: &[String], uid_min: u32) -> Result<(), String> {
    if names.is_empty() {
        let _ = nft(None, &["delete", "table", "inet", NAMES_TABLE]);
        Ok(())
    } else {
        nft(Some(&names_ruleset(names, uid_min)), &["-f", "-"])
    }
}

/// Whether the rules of [`hide_names`] are (still) there.
pub fn hides_names() -> bool {
    nft_output(None, &["list", "chain", "inet", NAMES_TABLE, "lookups"])
        .is_ok_and(|rules| rules.contains(" @names"))
}

pub fn http3_ruleset(ips: &HashSet<IpAddr>, uid_min: u32) -> String {
    let set = |name: &str, kind: &str, mut addresses: Vec<String>| {
        if addresses.is_empty() {
            return String::new();
        }
        addresses.sort_unstable();
        format!(
            "    set {name} {{\n        type {kind}; timeout {}s\n        elements = {{ {} }}\n    }}\n",
            HTTP3_REFUSED.as_secs(),
            addresses.join(", ")
        )
    };
    let v4 = ips.iter().filter(|ip| ip.is_ipv4());
    let v6 = ips.iter().filter(|ip| ip.is_ipv6());
    let v4 = set("v4", "ipv4_addr", v4.map(IpAddr::to_string).collect());
    let v6 = set("v6", "ipv6_addr", v6.map(IpAddr::to_string).collect());
    let mut s = format!(
        "table inet {CUT_TABLE} {{}}\ndelete table inet {CUT_TABLE}\ntable inet {CUT_TABLE} {{\n{v4}{v6}    chain cut {{\n        type filter hook output priority -150; policy accept;\n"
    );
    if uid_min > 0 {
        s.push_str(&format!("        meta skuid < {uid_min} return\n"));
    }
    if !v4.is_empty() {
        s.push_str("        ip daddr @v4 udp dport 443 reject\n");
    }
    if !v6.is_empty() {
        s.push_str("        ip6 daddr @v6 udp dport 443 reject\n");
    }
    s.push_str("    }\n}\n");
    s
}

/// End people's open HTTP/3 connections to these addresses by refusing them
/// for a moment ([`HTTP3_REFUSED`]). Unlike TCP connections they can't be
/// closed: Firefox's aren't even bound to an address. Browsers go back to
/// HTTPS over TCP then.
pub fn refuse_http3(ips: &HashSet<IpAddr>, uid_min: u32) -> Result<(), String> {
    nft(Some(&http3_ruleset(ips, uid_min)), &["-f", "-"])
}

/// Take back [`refuse_http3`] before its time is up.
pub fn allow_http3() {
    let _ = nft(None, &["delete", "table", "inet", CUT_TABLE]);
}

/// Whether the live `inet deepwork` table structurally matches `cfg` and `want`.
pub fn matches(cfg: &Config, want: NetWant) -> bool {
    match nft_output(None, &["-j", "list", "table", "inet", TABLE]) {
        Ok(json) => matches_json(&json, cfg, want),
        Err(_) => !want.any(),
    }
}

struct ParsedTable<'a> {
    has_table: bool,
    sets: HashMap<&'a str, bool>,
    chains: HashMap<&'a str, (&'a str, &'a str)>,
    rules: HashMap<&'a str, Vec<&'a [Value]>>,
}

impl<'a> ParsedTable<'a> {
    fn from_entries(entries: &'a [Value]) -> Self {
        let mut parsed = Self {
            has_table: false,
            sets: HashMap::new(),
            chains: HashMap::new(),
            rules: HashMap::new(),
        };

        let is_our_table = |obj: &Value, table_key: &str| {
            obj.get("family").and_then(Value::as_str) == Some("inet")
                && obj.get(table_key).and_then(Value::as_str) == Some(TABLE)
        };

        for entry in entries {
            if let Some(table) = entry.get("table")
                && is_our_table(table, "name")
            {
                parsed.has_table = true;
            }
            if let Some(set) = entry.get("set")
                && is_our_table(set, "table")
                && let Some(name) = set.get("name").and_then(Value::as_str)
            {
                let non_empty = set
                    .get("elem")
                    .and_then(Value::as_array)
                    .is_some_and(|e| !e.is_empty());
                parsed.sets.insert(name, non_empty);
            }
            if let Some(chain) = entry.get("chain")
                && is_our_table(chain, "table")
                && let Some(name) = chain.get("name").and_then(Value::as_str)
                && let Some(kind) = chain.get("type").and_then(Value::as_str)
                && let Some(hook) = chain.get("hook").and_then(Value::as_str)
            {
                parsed.chains.insert(name, (kind, hook));
            }
            if let Some(rule) = entry.get("rule")
                && is_our_table(rule, "table")
                && let Some(chain) = rule.get("chain").and_then(Value::as_str)
                && let Some(expr) = rule.get("expr").and_then(Value::as_array)
            {
                parsed.rules.entry(chain).or_default().push(expr.as_slice());
            }
        }

        parsed
    }

    fn chain_rules(&self, name: &str) -> &[&'a [Value]] {
        self.rules.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Verify the JSON output of `nft -j list table inet deepwork` against `cfg` and `want`.
pub(crate) fn matches_json(json: &str, cfg: &Config, want: NetWant) -> bool {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return false;
    };
    let Some(entries) = root.get("nftables").and_then(Value::as_array) else {
        return false;
    };

    let table = ParsedTable::from_entries(entries);
    if !want.any() {
        return !table.has_table;
    }
    if !table.has_table {
        return false;
    }
    if want.doh && (table.sets.get("doh4") != Some(&true) || table.sets.get("doh6") != Some(&true))
    {
        return false;
    }

    verify_guard_chain(&table, cfg, want) && verify_web_redirect_chain(&table, cfg, want)
}

fn verify_guard_chain(table: &ParsedTable<'_>, cfg: &Config, want: NetWant) -> bool {
    if table.chains.get("guard") != Some(&("filter", "output")) {
        return false;
    }
    let guard_rules = table.chain_rules("guard");
    if !has_mark_return(guard_rules, MARK) {
        return false;
    }
    if cfg.uid_min > 0 && !has_skuid_return(guard_rules, cfg.uid_min) {
        return false;
    }
    if want.tunnels && !has_oiftype_reject(guard_rules) {
        return false;
    }
    if want.doh
        && (!has_doh_reject(guard_rules, "ip", "@doh4")
            || !has_doh_reject(guard_rules, "ip6", "@doh6"))
    {
        return false;
    }
    if want.filter {
        if !has_udp_443_reject(guard_rules) {
            return false;
        }
        match cfg.filter {
            None => {
                if !has_web_refuse(guard_rules, "ip") || !has_web_refuse(guard_rules, "ip6") {
                    return false;
                }
            }
            Some(FilterPorts { v6: None, .. }) => {
                if !has_web_refuse(guard_rules, "ip6") {
                    return false;
                }
            }
            Some(_) => {}
        }
    }
    true
}

fn verify_web_redirect_chain(table: &ParsedTable<'_>, cfg: &Config, want: NetWant) -> bool {
    if want.filter
        && let Some(ports) = cfg.filter
    {
        if table.chains.get("web_redirect") != Some(&("nat", "output")) {
            return false;
        }
        let redir_rules = table.chain_rules("web_redirect");
        if !has_mark_return(redir_rules, MARK) {
            return false;
        }
        if cfg.uid_min > 0 && !has_skuid_return(redir_rules, cfg.uid_min) {
            return false;
        }
        if !has_loopback_return(redir_rules, "ip") || !has_loopback_return(redir_rules, "ip6") {
            return false;
        }
        if !has_redirect_rule(redir_rules, "ipv4", 443, ports.v4.0)
            || !has_redirect_rule(redir_rules, "ipv4", 80, ports.v4.1)
        {
            return false;
        }
        if let Some((tls6, http6)) = ports.v6
            && (!has_redirect_rule(redir_rules, "ipv6", 443, tls6)
                || !has_redirect_rule(redir_rules, "ipv6", 80, http6))
        {
            return false;
        }
        true
    } else {
        !table.chains.contains_key("web_redirect")
    }
}

fn value_as_u64(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    let s = v.as_str()?.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

fn expr_has_action(exprs: &[Value], action: &str) -> bool {
    exprs.iter().any(|e| e.get(action).is_some())
}

fn expr_matches_meta(exprs: &[Value], key: &str, op: &str, pred: impl Fn(&Value) -> bool) -> bool {
    exprs.iter().any(|e| {
        let Some(m) = e.get("match") else {
            return false;
        };
        m.get("op").and_then(Value::as_str) == Some(op)
            && m.pointer("/left/meta/key").and_then(Value::as_str) == Some(key)
            && m.get("right").is_some_and(&pred)
    })
}

fn expr_matches_payload(
    exprs: &[Value],
    protocol: &str,
    field: &str,
    op: &str,
    pred: impl Fn(&Value) -> bool,
) -> bool {
    exprs.iter().any(|e| {
        let Some(m) = e.get("match") else {
            return false;
        };
        m.get("op").and_then(Value::as_str) == Some(op)
            && m.pointer("/left/payload/protocol").and_then(Value::as_str) == Some(protocol)
            && m.pointer("/left/payload/field").and_then(Value::as_str) == Some(field)
            && m.get("right").is_some_and(&pred)
    })
}

fn has_mark_return(rules: &[&[Value]], mark: u32) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "return")
            && expr_matches_meta(exprs, "mark", "==", |r| {
                value_as_u64(r) == Some(u64::from(mark))
            })
    })
}

fn has_skuid_return(rules: &[&[Value]], uid_min: u32) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "return")
            && expr_matches_meta(exprs, "skuid", "<", |r| {
                value_as_u64(r) == Some(u64::from(uid_min))
            })
    })
}

fn has_oiftype_reject(rules: &[&[Value]]) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "reject") && expr_matches_meta(exprs, "oiftype", "==", |_| true)
    })
}

fn has_doh_reject(rules: &[&[Value]], protocol: &str, set_ref: &str) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "reject")
            && expr_matches_payload(exprs, protocol, "daddr", "==", |r| {
                r.as_str() == Some(set_ref)
            })
    })
}

fn has_udp_443_reject(rules: &[&[Value]]) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "reject")
            && expr_matches_payload(exprs, "udp", "dport", "==", |r| {
                value_as_u64(r) == Some(443)
            })
    })
}

fn has_web_refuse(rules: &[&[Value]], protocol: &str) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "reject")
            && expr_matches_payload(exprs, protocol, "daddr", "!=", |_| true)
            && expr_matches_payload(exprs, "tcp", "dport", "==", |_| true)
    })
}

fn has_loopback_return(rules: &[&[Value]], protocol: &str) -> bool {
    rules.iter().any(|exprs| {
        expr_has_action(exprs, "return")
            && expr_matches_payload(exprs, protocol, "daddr", "==", |_| true)
    })
}

fn has_redirect_rule(rules: &[&[Value]], family: &str, dport: u16, to_port: u16) -> bool {
    rules.iter().any(|exprs| {
        expr_matches_meta(exprs, "nfproto", "==", |r| r.as_str() == Some(family))
            && expr_matches_payload(exprs, "tcp", "dport", "==", |r| {
                value_as_u64(r) == Some(u64::from(dport))
            })
            && exprs.iter().any(|e| {
                e.pointer("/redirect/port").and_then(value_as_u64) == Some(u64::from(to_port))
            })
    })
}

#[cfg(test)]
pub(super) mod tests;
