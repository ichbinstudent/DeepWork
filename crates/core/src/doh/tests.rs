use super::*;
use crate::model::normalize_domain_cow;

#[test]
fn entries_are_valid() {
    for h in DOH_HOSTS {
        assert_eq!(normalize_domain_cow(h).as_deref(), Ok(*h), "{h}");
    }
    for a in DOH_IPV4 {
        let ip = a.split('/').next().unwrap();
        assert!(ip.parse::<std::net::Ipv4Addr>().is_ok(), "{a}");
    }
    for a in DOH_IPV6 {
        let ip = a.split('/').next().unwrap();
        assert!(ip.parse::<std::net::Ipv6Addr>().is_ok(), "{a}");
    }
}

#[test]
fn is_doh_host_matches_doh_hosts_only() {
    for h in DOH_HOSTS {
        assert!(is_doh_host(h), "expected DoH host: {h}");
    }
    for non_doh in [
        "",
        "example.com",
        "reddit.com",
        "docs.rs",
        "dns.google.example",
        "sub.cloudflare-dns.com",
    ] {
        assert!(!is_doh_host(non_doh), "unexpected DoH match: {non_doh}");
    }
}

/// nftables refuses a set with overlapping entries.
#[test]
fn addresses_do_not_overlap() {
    let parse = |text: &str, all: u32| {
        let (ip, bits) = text.split_once('/').unwrap_or((text, ""));
        let bits = bits.parse().unwrap_or(all);
        let start = match ip.parse().unwrap() {
            std::net::IpAddr::V4(ip) => u128::from(u32::from(ip)),
            std::net::IpAddr::V6(ip) => u128::from(ip),
        };
        (
            start,
            start + ((1u128 << (all - bits)) - 1),
            text.to_string(),
        )
    };
    for (list, all) in [(DOH_IPV4, 32), (DOH_IPV6, 128)] {
        let mut nets: Vec<_> = list.iter().map(|text| parse(text, all)).collect();
        nets.sort();
        for pair in nets.windows(2) {
            assert!(pair[0].1 < pair[1].0, "{} and {}", pair[0].2, pair[1].2);
        }
    }
}
