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

#[test]
fn byte_native_helpers_match_string_helpers_and_preserve_non_utf8() {
    let domains = vec![
        "reddit.com".to_string(),
        "www.reddit.com".to_string(),
        "m.reddit.com".to_string(),
        "dns.google".to_string(),
        "example.org".to_string(),
    ];
    let exact = ["dns.google", "www.dns.google", "one.one.one.one"];
    let exact_set: BTreeSet<String> = exact.iter().map(|s| (*s).to_string()).collect();

    assert!(render_section_bytes(&[], &[]).is_empty());

    // Exact byte-for-byte parity with legacy BTreeSet<String> expansion order & dedup.
    let mut legacy_all = expand(&domains);
    legacy_all.extend(exact.iter().map(|h| (*h).to_string()));
    let mut expected = String::new();
    expected.push_str(BEGIN);
    expected.push('\n');
    for host in &legacy_all {
        expected.push_str("0.0.0.0 ");
        expected.push_str(host);
        expected.push_str("\n:: ");
        expected.push_str(host);
        expected.push('\n');
    }
    expected.push_str(END);
    expected.push('\n');

    let section_bytes = render_section_bytes(&domains, &exact);
    assert_eq!(section_bytes, expected.as_bytes());
    assert_eq!(render_section(&domains, &exact).as_bytes(), section_bytes);

    let latin1 = b"127.0.0.1 localhost\n10.0.0.2 caf\xe9 # Latin-1 \xff\xfe\n";
    let crlf_with_ws = format!(
        "127.0.0.1 localhost\r\n\r\n{BEGIN}   \t\r\n0.0.0.0 stale.example\r\n{END}  \r\n10.0.0.9 nas\r\n"
    );

    for original in [
        BASE.as_bytes(),
        latin1.as_slice(),
        crlf_with_ws.as_bytes(),
        b"",
    ] {
        let text = from_bytes(original);
        assert_eq!(has_section_bytes(original), has_section(&text));
        assert_eq!(strip_bytes(original), to_bytes(&strip(&text)));

        let applied_bytes = apply_section_bytes(original, &section_bytes);
        let applied_legacy = to_bytes(&render(&text, &domains, &exact_set));
        assert_eq!(applied_bytes, applied_legacy);
        assert!(has_section_bytes(&applied_bytes));

        // Roundtrip removal keeps every non-managed byte untouched.
        let stripped_bytes = apply_section_bytes(&applied_bytes, &[]);
        assert_eq!(
            stripped_bytes,
            to_bytes(&apply_section(&from_bytes(&applied_bytes), ""))
        );
        assert!(!has_section_bytes(&stripped_bytes));
    }

    // Confirm raw Latin-1 / invalid UTF-8 bytes survive add -> remove identically.
    let blocked = apply_section_bytes(latin1, &section_bytes);
    assert!(blocked.starts_with(latin1));
    assert_eq!(apply_section_bytes(&blocked, &[]), latin1);
}

#[test]
fn main_names_are_the_most_important_ones() {
    let domains: Vec<String> = ["www.b.example", "b.example"]
        .into_iter()
        .map(String::from)
        .chain((0..MAX_MAIN_NAMES).map(|i| format!("site{i}.example")))
        .collect();
    let names = main_names(&domains, &["dns.google", "b.example"]);
    assert_eq!(names[..3], ["dns.google", "b.example", "www.b.example"]);
    assert_eq!(names.len(), MAX_MAIN_NAMES);
    let unique: BTreeSet<&String> = names.iter().collect();
    assert_eq!(unique.len(), names.len());
    let section = render_section_bytes(&domains, &["dns.google", "b.example"]);
    let section = String::from_utf8(section).unwrap();
    let written: BTreeSet<&str> = section
        .lines()
        .filter_map(|line| line.strip_prefix("0.0.0.0 "))
        .collect();
    assert!(names.iter().all(|name| written.contains(name.as_str())));
}
