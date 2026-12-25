use super::*;

fn cfg() -> Config {
    Config {
        uid_min: 1000,
        filter: Some(FilterPorts {
            v4: (41443, 41080),
            v6: Some((41444, 41081)),
        }),
    }
}

#[test]
fn ruleset_shapes() {
    let both = ruleset(
        &cfg(),
        NetWant {
            doh: true,
            filter: true,
            ..Default::default()
        },
    );
    assert!(both.contains("set doh4"));
    assert!(both.contains("meta nfproto ipv4 tcp dport 443 redirect to :41443"));
    assert!(both.contains("meta nfproto ipv6 tcp dport 80 redirect to :41081"));
    assert!(!both.contains("reject with tcp reset"));
    assert!(both.contains("meta skuid < 1000 return"));
    assert!(both.contains("udp dport 443 reject"));
    assert!(!both.contains("oiftype"));
    let tunnels = ruleset(
        &cfg(),
        NetWant {
            tunnels: true,
            ..Default::default()
        },
    );
    assert!(tunnels.contains("meta oiftype { 0xfffe, ipip, ipip6, ipgre, 0x337, sit } reject"));
    assert!(tunnels.contains("meta skuid < 1000 return"));
    assert!(!tunnels.contains("redirect"));
    let doh = ruleset(
        &cfg(),
        NetWant {
            doh: true,
            ..Default::default()
        },
    );
    assert!(!doh.contains("redirect"));
    assert!(!doh.contains("udp dport 443 reject"));
    let filter = ruleset(
        &Config {
            uid_min: 0,
            ..cfg()
        },
        NetWant {
            filter: true,
            ..Default::default()
        },
    );
    assert!(!filter.contains("doh4"));
    assert!(!filter.contains("skuid"));

    // Without IPv6 the filter can't take IPv6 traffic: it's refused.
    let filter = NetWant {
        filter: true,
        ..Default::default()
    };
    let v4_only = ruleset(
        &Config {
            filter: Some(FilterPorts {
                v4: (41443, 41080),
                v6: None,
            }),
            ..cfg()
        },
        filter,
    );
    assert!(v4_only.contains("ip6 daddr != ::1 tcp dport { 80, 443 } reject"));
    assert!(!v4_only.contains("ip daddr != 127.0.0.0/8"));
    assert!(!v4_only.contains("nfproto ipv6"));
    // Without the filter, web traffic is refused rather than let through.
    let down = ruleset(
        &Config {
            filter: None,
            ..cfg()
        },
        filter,
    );
    assert!(down.contains("ip daddr != 127.0.0.0/8 tcp dport { 80, 443 } reject"));
    assert!(!down.contains("redirect"));
}

pub(crate) fn mock_nft_json(cfg: &Config, want: NetWant) -> serde_json::Value {
    use serde_json::json;

    let mut entries = vec![json!({"metainfo": {"json_schema_version": 1}})];
    if !want.any() {
        return json!({"nftables": entries});
    }
    entries.push(json!({"table": {"family": "inet", "name": TABLE}}));
    if want.doh {
        entries.push(json!({
            "set": {
                "family": "inet",
                "name": "doh4",
                "table": TABLE,
                "type": "ipv4_addr",
                "flags": ["interval"],
                "elem": ["1.1.1.1", "8.8.8.8"]
            }
        }));
        entries.push(json!({
            "set": {
                "family": "inet",
                "name": "doh6",
                "table": TABLE,
                "type": "ipv6_addr",
                "flags": ["interval"],
                "elem": ["2606:4700:4700::1111"]
            }
        }));
    }
    entries.push(json!({
        "chain": {
            "family": "inet",
            "table": TABLE,
            "name": "guard",
            "type": "filter",
            "hook": "output",
            "prio": -150,
            "policy": "accept"
        }
    }));
    let rule = |chain: &str, expr: serde_json::Value| {
        json!({
            "rule": {
                "family": "inet",
                "table": TABLE,
                "chain": chain,
                "expr": expr
            }
        })
    };
    entries.push(rule(
        "guard",
        json!([
            {"match": {"op": "==", "left": {"meta": {"key": "mark"}}, "right": MARK}},
            {"return": null}
        ]),
    ));
    if cfg.uid_min > 0 {
        entries.push(rule(
            "guard",
            json!([
                {"match": {"op": "<", "left": {"meta": {"key": "skuid"}}, "right": cfg.uid_min}},
                {"return": null}
            ]),
        ));
    }
    if want.tunnels {
        entries.push(rule(
            "guard",
            json!([
                {"match": {"op": "==", "left": {"meta": {"key": "oiftype"}}, "right": {"set": [65534, "ipip"]}}},
                {"reject": null}
            ]),
        ));
    }
    if want.doh {
        entries.push(rule(
            "guard",
            json!([
                {"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": "@doh4"}},
                {"reject": null}
            ]),
        ));
        entries.push(rule(
            "guard",
            json!([
                {"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": "@doh6"}},
                {"reject": null}
            ]),
        ));
    }
    if want.filter {
        entries.push(rule(
            "guard",
            json!([
                {"match": {"op": "==", "left": {"payload": {"protocol": "udp", "field": "dport"}}, "right": 443}},
                {"reject": null}
            ]),
        ));
        let refuse = |proto: &str| {
            rule(
                "guard",
                json!([
                    {"match": {"op": "!=", "left": {"payload": {"protocol": proto, "field": "daddr"}}, "right": "::1"}},
                    {"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": {"set": [80, 443]}}},
                    {"reject": {"type": "tcp reset"}}
                ]),
            )
        };
        match cfg.filter {
            None => {
                entries.push(refuse("ip"));
                entries.push(refuse("ip6"));
            }
            Some(FilterPorts { v6: None, .. }) => entries.push(refuse("ip6")),
            Some(_) => {}
        }
    }
    if want.filter
        && let Some(ports) = cfg.filter
    {
        entries.push(json!({
            "chain": {
                "family": "inet",
                "table": TABLE,
                "name": "web_redirect",
                "type": "nat",
                "hook": "output",
                "prio": -100,
                "policy": "accept"
            }
        }));
        entries.push(rule(
            "web_redirect",
            json!([
                {"match": {"op": "==", "left": {"meta": {"key": "mark"}}, "right": MARK}},
                {"return": null}
            ]),
        ));
        if cfg.uid_min > 0 {
            entries.push(rule(
                "web_redirect",
                json!([
                    {"match": {"op": "<", "left": {"meta": {"key": "skuid"}}, "right": cfg.uid_min}},
                    {"return": null}
                ]),
            ));
        }
        entries.push(rule(
            "web_redirect",
            json!([
                {"match": {"op": "==", "left": {"payload": {"protocol": "ip", "field": "daddr"}}, "right": {"prefix": {"addr": "127.0.0.0", "len": 8}}}},
                {"return": null}
            ]),
        ));
        entries.push(rule(
            "web_redirect",
            json!([
                {"match": {"op": "==", "left": {"payload": {"protocol": "ip6", "field": "daddr"}}, "right": "::1"}},
                {"return": null}
            ]),
        ));
        let redir = |family: &str, dport: u16, to_port: u16| {
            rule(
                "web_redirect",
                json!([
                    {"match": {"op": "==", "left": {"meta": {"key": "nfproto"}}, "right": family}},
                    {"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": dport}},
                    {"redirect": {"port": to_port}}
                ]),
            )
        };
        entries.push(redir("ipv4", 443, ports.v4.0));
        entries.push(redir("ipv4", 80, ports.v4.1));
        if let Some((tls6, http6)) = ports.v6 {
            entries.push(redir("ipv6", 443, tls6));
            entries.push(redir("ipv6", 80, http6));
        }
    }
    json!({"nftables": entries})
}

#[test]
fn structural_matches_json_detects_flushed_or_altered_rules() {
    let want = NetWant {
        doh: true,
        filter: true,
        tunnels: true,
    };
    let c = cfg();
    let intact = mock_nft_json(&c, want);
    assert!(matches_json(&intact.to_string(), &c, want));

    // Flushing `guard` while keeping `table inet deepwork` and empty `chain guard` fails.
    let mut flushed_guard = intact.clone();
    flushed_guard["nftables"]
        .as_array_mut()
        .unwrap()
        .retain(|e| e.pointer("/rule/chain").and_then(Value::as_str) != Some("guard"));
    assert!(!matches_json(&flushed_guard.to_string(), &c, want));

    // Flushing `web_redirect` while keeping `table inet deepwork` fails.
    let mut flushed_redir = intact.clone();
    flushed_redir["nftables"]
        .as_array_mut()
        .unwrap()
        .retain(|e| e.pointer("/rule/chain").and_then(Value::as_str) != Some("web_redirect"));
    assert!(!matches_json(&flushed_redir.to_string(), &c, want));

    // Altering a redirect port fails.
    let altered_port = intact.to_string().replace("41443", "59999");
    assert!(!matches_json(&altered_port, &c, want));

    // Emptying `doh4` set fails.
    let mut empty_doh = intact.clone();
    for entry in empty_doh["nftables"].as_array_mut().unwrap() {
        if entry.pointer("/set/name").and_then(Value::as_str) == Some("doh4") {
            entry["set"]["elem"] = serde_json::json!([]);
        }
    }
    assert!(!matches_json(&empty_doh.to_string(), &c, want));

    // Keeping `web_redirect` around when filtering is disabled fails.
    let no_filter = NetWant {
        doh: true,
        filter: false,
        tunnels: true,
    };
    assert!(!matches_json(&intact.to_string(), &c, no_filter));

    // Malformed or unexpected JSON returns false without panicking.
    assert!(!matches_json("not json", &c, want));
    assert!(!matches_json("{}", &c, want));
    assert!(!matches_json(
        r#"{"nftables": [123, null, {"rule": "bad"}]}"#,
        &c,
        want
    ));
}

#[test]
fn matches_json_handles_idle_want() {
    let c = cfg();
    let idle = NetWant::default();

    let empty = mock_nft_json(&c, idle);
    assert!(matches_json(&empty.to_string(), &c, idle));

    let with_our_table =
        serde_json::json!({"nftables": [{"table": {"family": "inet", "name": TABLE}}]});
    assert!(!matches_json(&with_our_table.to_string(), &c, idle));

    let with_foreign_tables = serde_json::json!({
        "nftables": [
            {"table": {"family": "ip", "name": TABLE}},
            {"table": {"family": "inet", "name": "other"}}
        ]
    });
    assert!(matches_json(&with_foreign_tables.to_string(), &c, idle));
}

#[test]
fn matches_json_handles_zero_uid_min() {
    let want = NetWant {
        doh: true,
        filter: true,
        tunnels: true,
    };
    let zero_uid = Config {
        uid_min: 0,
        ..cfg()
    };
    let json = mock_nft_json(&zero_uid, want);
    assert!(matches_json(&json.to_string(), &zero_uid, want));

    // Requiring uid_min > 0 fails when skuid rules are absent.
    assert!(!matches_json(&json.to_string(), &cfg(), want));
}

#[test]
fn matches_json_handles_filter_down_and_ipv4_only() {
    let want = NetWant {
        filter: true,
        ..Default::default()
    };

    // cfg.filter == None: refuse both IPv4 and IPv6 in `guard`, no `web_redirect`.
    let down = Config {
        filter: None,
        ..cfg()
    };
    let down_json = mock_nft_json(&down, want);
    assert!(matches_json(&down_json.to_string(), &down, want));

    let mut missing_v4_refuse = down_json.clone();
    missing_v4_refuse["nftables"]
        .as_array_mut()
        .unwrap()
        .retain(|e| {
            !e.pointer("/rule/expr")
                .and_then(Value::as_array)
                .is_some_and(|exprs| {
                    exprs.iter().any(|x| {
                        x.pointer("/match/op").and_then(Value::as_str) == Some("!=")
                            && x.pointer("/match/left/payload/protocol")
                                .and_then(Value::as_str)
                                == Some("ip")
                    })
                })
        });
    assert!(!matches_json(&missing_v4_refuse.to_string(), &down, want));

    let mut stray_redirect = down_json;
    stray_redirect["nftables"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "chain": {
                "family": "inet",
                "table": TABLE,
                "name": "web_redirect",
                "type": "nat",
                "hook": "output"
            }
        }));
    assert!(!matches_json(&stray_redirect.to_string(), &down, want));

    // IPv4-only FilterPorts { v6: None, .. }: refuse IPv6 in `guard`, redirect IPv4.
    let v4_only = Config {
        filter: Some(FilterPorts {
            v4: (41443, 41080),
            v6: None,
        }),
        ..cfg()
    };
    let v4_json = mock_nft_json(&v4_only, want);
    assert!(matches_json(&v4_json.to_string(), &v4_only, want));

    let mut missing_v6_refuse = v4_json.clone();
    missing_v6_refuse["nftables"]
        .as_array_mut()
        .unwrap()
        .retain(|e| {
            !e.pointer("/rule/expr")
                .and_then(Value::as_array)
                .is_some_and(|exprs| {
                    exprs.iter().any(|x| {
                        x.pointer("/match/op").and_then(Value::as_str) == Some("!=")
                            && x.pointer("/match/left/payload/protocol")
                                .and_then(Value::as_str)
                                == Some("ip6")
                    })
                })
        });
    assert!(!matches_json(
        &missing_v6_refuse.to_string(),
        &v4_only,
        want
    ));
    assert!(!matches_json(
        &v4_json.to_string().replace("41080", "59998"),
        &v4_only,
        want
    ));
}

#[test]
fn matches_json_ignores_foreign_table_entries() {
    use serde_json::json;

    let c = cfg();
    let want = NetWant {
        doh: true,
        filter: false,
        tunnels: true,
    };
    let mut mixed = mock_nft_json(&c, want);
    mixed["nftables"].as_array_mut().unwrap().extend([
        json!({"table": {"family": "ip", "name": TABLE}}),
        json!({"table": {"family": "inet", "name": "other"}}),
        json!({
            "set": {
                "family": "inet",
                "table": "other",
                "name": "doh4",
                "elem": []
            }
        }),
        json!({
            "chain": {
                "family": "inet",
                "table": "other",
                "name": "web_redirect",
                "type": "nat",
                "hook": "output"
            }
        }),
        json!({
            "chain": {
                "family": "ip",
                "table": TABLE,
                "name": "guard",
                "type": "nat",
                "hook": "input"
            }
        }),
        json!({
            "rule": {
                "family": "ip",
                "table": TABLE,
                "chain": "guard",
                "expr": []
            }
        }),
    ]);
    // Foreign entries must not override our sets/chains or trigger web_redirect presence failure.
    assert!(matches_json(&mixed.to_string(), &c, want));

    // Foreign entries alone cannot satisfy `inet deepwork`.
    let foreign_only = mock_nft_json(&c, want)
        .to_string()
        .replace(r#""family":"inet""#, r#""family":"ip""#);
    assert!(!matches_json(&foreign_only, &c, want));
}

#[test]
fn http3_ruleset_names_only_the_given_addresses() {
    let ips =
        |list: &[&str]| -> HashSet<IpAddr> { list.iter().map(|ip| ip.parse().unwrap()).collect() };
    let both = http3_ruleset(&ips(&["203.0.113.9", "203.0.113.7", "2001:db8::7"]), 1000);
    assert_eq!(
        both,
        "table inet deepwork_cut {}
delete table inet deepwork_cut
table inet deepwork_cut {
    set v4 {
        type ipv4_addr; timeout 45s
        elements = { 203.0.113.7, 203.0.113.9 }
    }
    set v6 {
        type ipv6_addr; timeout 45s
        elements = { 2001:db8::7 }
    }
    chain cut {
        type filter hook output priority -150; policy accept;
        meta skuid < 1000 return
        ip daddr @v4 udp dport 443 reject
        ip6 daddr @v6 udp dport 443 reject
    }
}
"
    );
    // nft refuses a set without elements.
    let v4 = http3_ruleset(&ips(&["203.0.113.7"]), 0);
    assert!(!v4.contains("v6") && !v4.contains("skuid"), "{v4}");
    let v6 = http3_ruleset(&ips(&["2001:db8::7"]), 0);
    assert!(!v6.contains("v4"), "{v6}");
}

#[test]
fn names_ruleset_matches_whole_names() {
    let names = |list: &[&str]| -> Vec<String> { list.iter().map(|n| (*n).into()).collect() };
    let long = format!("{}.{}.example", "a".repeat(26), "b".repeat(27));
    let too_long = format!("a{long}");
    assert_eq!(dns_name(&long).len(), LONGEST_NAME);
    let both = names_ruleset(&names(&["x.com", "ab.example", "y.net", &too_long]), 1000);
    assert_eq!(
        both,
        "table inet deepwork_names {}
delete table inet deepwork_names
table inet deepwork_names {
    set names7 {
        typeof @th,160,56
        elements = { 0x017803636f6d00, 0x0179036e657400 }
    }
    set names12 {
        typeof @th,160,96
        elements = { 0x026162076578616d706c6500 }
    }
    chain lookups {
        type filter hook output priority -150; policy accept;
        udp dport != 53 return
        meta skuid < 1000 return
        @th,160,56 @names7 reject
        @th,160,96 @names12 reject
    }
}
"
    );
    let all = names_ruleset(&names(&[&long]), 0);
    assert!(
        all.contains("set names64") && !all.contains("skuid"),
        "{all}"
    );
}
