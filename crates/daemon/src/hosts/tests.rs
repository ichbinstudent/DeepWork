use super::*;

const BASE: &str = "127.0.0.1 localhost\n::1 localhost\n";

#[test]
fn roundtrip() {
    let d = ["reddit.com".to_string()];
    let none = BTreeSet::new();
    let r = render(BASE, &d, &none);
    assert!(r.starts_with(BASE));
    assert!(r.contains("0.0.0.0 reddit.com\n"));
    assert!(r.contains(":: www.reddit.com\n"));
    assert_eq!(render(&r, &d, &none), r, "idempotent");
    assert_eq!(render(&r, &[], &none), BASE);
    assert_eq!(strip(&r), BASE);
}

/// Adding many domains never takes subdomains away from the domains
/// that come first.
#[test]
fn additions_dont_push_out_earlier_domains() {
    let mut d = vec!["reddit.com".to_string()];
    assert!(expand(&d).contains("old.reddit.com"));
    d.extend((0..5000).map(|i| format!("a{i}.example")));
    let all = expand(&d);
    assert!(all.contains("old.reddit.com"));
    assert!(all.contains("old.a0.example"));
    assert!(!all.contains("old.a4999.example"));
    assert!(all.contains("www.a4999.example") && all.contains("a4999.example"));
}

#[test]
fn keeps_user_lines_after_section() {
    let d = ["a.com".to_string()];
    let none = BTreeSet::new();
    let r = render(BASE, &d, &none) + "10.0.0.1 nas\n";
    let again = render(&r, &d, &none);
    assert!(again.contains("10.0.0.1 nas"));
    assert_eq!(again.matches(BEGIN).count(), 1);
}

/// A hosts file that isn't UTF-8 keeps every byte, and so does one that is.
#[test]
fn keeps_every_byte() {
    let d = ["a.com".to_string()];
    let none = BTreeSet::new();
    for original in [
        &b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1\n"[..],
        "127.0.0.1 localhost\n10.0.0.3 nas # Grüße\n".as_bytes(),
    ] {
        let text = from_bytes(original);
        assert!(!has_section(&text));
        let blocked = to_bytes(&render(&text, &d, &none));
        assert!(blocked.starts_with(original));
        assert!(has_section(&from_bytes(&blocked)));
        assert_eq!(
            to_bytes(&render(&from_bytes(&blocked), &[], &none)),
            original
        );
    }
}

#[test]
fn section_matches_render_byte_for_byte() {
    let domains = ["reddit.com".to_string(), "news.ycombinator.com".to_string()];
    let exact = ["dns.google", "one.one.one.one"];
    let exact_set: BTreeSet<String> = exact.iter().map(|s| (*s).to_string()).collect();

    assert!(render_section(&[], &[]).is_empty());
    assert_eq!(apply_section(BASE, ""), render(BASE, &[], &BTreeSet::new()));

    let section = render_section(&domains, &exact);
    assert!(section.starts_with(BEGIN));
    assert!(section.ends_with(&format!("{END}\n")));

    for input in [
        BASE.to_string(),
        format!("{BASE}\n{section}10.0.0.1 nas\n"),
        from_bytes(b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1\n"),
    ] {
        let via_section = apply_section(&input, &section);
        let via_render = render(&input, &domains, &exact_set);
        assert_eq!(via_section, via_render);
        assert_eq!(
            to_bytes(&apply_section(&via_section, "")),
            to_bytes(&render(&via_render, &[], &BTreeSet::new()))
        );
    }
}

#[test]
fn render_caps_domains_and_keeps_exact_hosts() {
    let mut domains = vec!["reddit.com".to_string()];
    domains.extend((0..MAX_HOSTS_DOMAINS + 5).map(|i| format!("a{i}.example")));
    let exact = BTreeSet::from(["dns.google".to_string()]);
    let rendered = render(BASE, &domains, &exact);

    assert!(rendered.contains("0.0.0.0 reddit.com\n"));
    assert!(rendered.contains("0.0.0.0 old.reddit.com\n"));
    let last_included = format!("a{}.example", MAX_HOSTS_DOMAINS - 2);
    let first_truncated = format!("a{}.example", MAX_HOSTS_DOMAINS - 1);
    assert!(rendered.contains(&format!("0.0.0.0 {last_included}\n")));
    assert!(!rendered.contains(&format!("0.0.0.0 {first_truncated}\n")));
    assert!(rendered.contains("0.0.0.0 dns.google\n"));
    assert!(rendered.contains(":: dns.google\n"));
}
