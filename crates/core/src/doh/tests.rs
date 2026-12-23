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
