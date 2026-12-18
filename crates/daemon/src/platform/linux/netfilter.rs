//! nftables rules for encrypted-DNS blocking and HTTPS filtering.
//!
//! Everything lives in one table, `inet deepwork`, which is replaced
//! atomically and deleted when nothing needs it. Only processes of regular
//! users (uid >= `uid_min`) are affected, so system services such as
//! systemd-resolved (including DNS over TLS configured there) keep working.

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

use deepwork_core::doh::{DOH_IPV4, DOH_IPV6};
use serde_json::Value;

use super::proxy::MARK;
use crate::platform::NetWant;

pub const TABLE: &str = "deepwork";

/// Interface types of VPN and tunnel devices: `none` (0xfffe) covers tun
/// devices (OpenVPN, Tailscale, most VPN apps) and WireGuard; the others are
/// IP-in-IP and GRE tunnels. Ethernet, Wi-Fi, PPP and loopback stay open.
const TUNNEL_TYPES: &str = "0xfffe, ipip, ipip6, ipgre, sit";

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

fn nft_output(input: Option<&str>, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new("nft")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run nft: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn nft(input: Option<&str>, args: &[&str]) -> Result<(), String> {
    let mut child = Command::new("nft")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run nft: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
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

/// Whether the live `inet deepwork` table structurally matches `cfg` and `want`.
pub fn matches(cfg: &Config, want: NetWant) -> bool {
    match nft_output(None, &["-j", "list", "table", "inet", TABLE]) {
        Ok(json) => matches_json(&json, cfg, want),
        Err(_) => !want.any(),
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

    let mut has_table = false;
    let mut sets: HashMap<&str, bool> = HashMap::new();
    let mut chains: HashMap<&str, (&str, &str)> = HashMap::new();
    let mut rules: HashMap<&str, Vec<&[Value]>> = HashMap::new();

    for entry in entries {
        if let Some(table) = entry.get("table")
            && table.get("family").and_then(Value::as_str) == Some("inet")
            && table.get("name").and_then(Value::as_str) == Some(TABLE)
        {
            has_table = true;
        }
        if let Some(set) = entry.get("set")
            && set.get("family").and_then(Value::as_str) == Some("inet")
            && set.get("table").and_then(Value::as_str) == Some(TABLE)
            && let Some(name) = set.get("name").and_then(Value::as_str)
        {
            let non_empty = set
                .get("elem")
                .and_then(Value::as_array)
                .is_some_and(|e| !e.is_empty());
            sets.insert(name, non_empty);
        }
        if let Some(chain) = entry.get("chain")
            && chain.get("family").and_then(Value::as_str) == Some("inet")
            && chain.get("table").and_then(Value::as_str) == Some(TABLE)
            && let Some(name) = chain.get("name").and_then(Value::as_str)
            && let Some(kind) = chain.get("type").and_then(Value::as_str)
            && let Some(hook) = chain.get("hook").and_then(Value::as_str)
        {
            chains.insert(name, (kind, hook));
        }
        if let Some(rule) = entry.get("rule")
            && rule.get("family").and_then(Value::as_str) == Some("inet")
            && rule.get("table").and_then(Value::as_str) == Some(TABLE)
            && let Some(chain) = rule.get("chain").and_then(Value::as_str)
            && let Some(expr) = rule.get("expr").and_then(Value::as_array)
        {
            rules.entry(chain).or_default().push(expr.as_slice());
        }
    }

    if !want.any() {
        return !has_table;
    }
    if !has_table {
        return false;
    }
    if want.doh && (sets.get("doh4") != Some(&true) || sets.get("doh6") != Some(&true)) {
        return false;
    }

    // Verify `guard` chain structure and required rules.
    if chains.get("guard") != Some(&("filter", "output")) {
        return false;
    }
    let guard_rules = rules.get("guard").map(Vec::as_slice).unwrap_or(&[]);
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

    // Verify `web_redirect` chain structure and redirect ports.
    if want.filter
        && let Some(ports) = cfg.filter
    {
        if chains.get("web_redirect") != Some(&("nat", "output")) {
            return false;
        }
        let redir_rules = rules.get("web_redirect").map(Vec::as_slice).unwrap_or(&[]);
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
    } else if chains.contains_key("web_redirect") {
        return false;
    }

    true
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
