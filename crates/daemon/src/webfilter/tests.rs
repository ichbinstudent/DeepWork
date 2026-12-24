use super::*;

fn sni_extension(sni: &str) -> Vec<u8> {
    let name = sni.as_bytes();
    let mut sn = Vec::new();
    sn.extend_from_slice(&((name.len() + 3) as u16).to_be_bytes());
    sn.push(0);
    sn.extend_from_slice(&(name.len() as u16).to_be_bytes());
    sn.extend_from_slice(name);
    let mut ext = Vec::new();
    ext.extend_from_slice(&[0x00, 0x00]);
    ext.extend_from_slice(&(sn.len() as u16).to_be_bytes());
    ext.extend_from_slice(&sn);
    ext
}

fn ech_extension() -> Vec<u8> {
    // Extension type 0xfe0d (encrypted_client_hello) with minimal payload.
    vec![0xfe, 0x0d, 0x00, 0x04, 0x00, 0x01, 0x02, 0x03]
}

fn client_hello_with_extensions(ext: &[u8]) -> Vec<u8> {
    let mut body = vec![0x03, 0x03];
    body.extend_from_slice(&[7u8; 32]);
    body.push(32);
    body.extend_from_slice(&[9u8; 32]);
    body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01]);
    body.extend_from_slice(&[0x01, 0x00]);
    body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
    body.extend_from_slice(ext);

    let mut hs = vec![0x01];
    hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    hs.extend_from_slice(&body);
    let mut rec = vec![0x16, 0x03, 0x01];
    rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
    rec.extend_from_slice(&hs);
    rec
}

/// Minimal but well-formed ClientHello with an SNI extension.
pub fn client_hello(sni: &str) -> Vec<u8> {
    let mut ext = Vec::new();
    // some unrelated extension first (supported_groups)
    ext.extend_from_slice(&[0x00, 0x0a, 0x00, 0x04, 0x00, 0x02, 0x00, 0x1d]);
    ext.extend_from_slice(&sni_extension(sni));
    client_hello_with_extensions(&ext)
}

/// Well-formed ClientHello with an SNI extension and an ECH (`0xfe0d`)
/// extension placed either before or after `server_name`.
pub fn client_hello_with_ech(sni: &str, ech_before_sni: bool) -> Vec<u8> {
    let mut ext = Vec::new();
    ext.extend_from_slice(&[0x00, 0x0a, 0x00, 0x04, 0x00, 0x02, 0x00, 0x1d]);
    if ech_before_sni {
        ext.extend_from_slice(&ech_extension());
        ext.extend_from_slice(&sni_extension(sni));
    } else {
        ext.extend_from_slice(&sni_extension(sni));
        ext.extend_from_slice(&ech_extension());
    }
    client_hello_with_extensions(&ext)
}

#[test]
fn reads_sni() {
    let hello = client_hello("Www.Reddit.com");
    let (raw, info) = read_client_hello(&mut hello.as_slice()).unwrap();
    assert_eq!(raw, hello);
    assert_eq!(info.sni.as_deref(), Some("www.reddit.com"));
    assert!(!info.has_ech);
}

#[test]
fn detects_ech_before_and_after_sni() {
    for ech_before_sni in [true, false] {
        let hello = client_hello_with_ech("cloudflare-ech.com", ech_before_sni);
        let (raw, info) = read_client_hello(&mut hello.as_slice()).unwrap();
        assert_eq!(raw, hello);
        assert_eq!(
            info,
            ClientHelloInfo {
                sni: Some("cloudflare-ech.com".into()),
                has_ech: true,
            },
            "ech_before_sni={ech_before_sni}"
        );
    }
}

#[test]
fn truncated_extensions_fail_closed() {
    // 1. Extension payload length exceeds the extensions block.
    let mut bad_ext = sni_extension("example.org");
    bad_ext.extend_from_slice(&[0xfe, 0x0d, 0x00, 0x10, 0x00, 0x01]); // claims 16 bytes, only 2 present
    let hello = client_hello_with_extensions(&bad_ext);
    let (_, info) = read_client_hello(&mut hello.as_slice()).unwrap();
    assert_eq!(info, ClientHelloInfo::default());

    // 2. Trailing incomplete extension header (fewer than 4 bytes).
    let mut trailing = sni_extension("example.org");
    trailing.extend_from_slice(&[0xfe, 0x0d]);
    let hello = client_hello_with_extensions(&trailing);
    let (_, info) = read_client_hello(&mut hello.as_slice()).unwrap();
    assert_eq!(info, ClientHelloInfo::default());

    // 3. Extensions block length exceeds the ClientHello handshake message.
    let mut hs = client_hello("example.org")[5..].to_vec();
    // Truncate the last 4 bytes of the handshake while keeping the declared ext_len intact.
    hs.truncate(hs.len() - 4);
    assert_eq!(parse_client_hello(&hs), ClientHelloInfo::default());

    // 4. Overflowing extension length (0xffff) after SNI.
    let mut overflow_ext = sni_extension("example.org");
    overflow_ext.extend_from_slice(&[0x00, 0x0b, 0xff, 0xff, 0x00]);
    let hello = client_hello_with_extensions(&overflow_ext);
    let (_, info) = read_client_hello(&mut hello.as_slice()).unwrap();
    assert_eq!(info, ClientHelloInfo::default());
}

#[test]
fn reads_fragmented_hello() {
    // split the handshake across two TLS records
    let hello = client_hello("example.org");
    let hs = &hello[5..];
    let (a, b) = hs.split_at(20);
    let mut two = vec![0x16, 0x03, 0x01];
    two.extend_from_slice(&(a.len() as u16).to_be_bytes());
    two.extend_from_slice(a);
    two.extend_from_slice(&[0x16, 0x03, 0x01]);
    two.extend_from_slice(&(b.len() as u16).to_be_bytes());
    two.extend_from_slice(b);
    let (raw, info) = read_client_hello(&mut two.as_slice()).unwrap();
    assert_eq!(raw, two);
    assert_eq!(info.sni.as_deref(), Some("example.org"));
    assert!(!info.has_ech);
}

#[test]
fn garbage_is_not_a_hello() {
    let (_, info) = read_client_hello(&mut &b"GET / HTTP/1.1\r\n\r\n"[..]).unwrap();
    assert_eq!(info, ClientHelloInfo::default());
    assert_eq!(
        parse_client_hello(&[1, 0, 0, 3, 3, 3]),
        ClientHelloInfo::default()
    );
}

fn blocked() -> HashSet<String> {
    ["reddit.com".to_string()].into()
}

/// Feed `input` in pieces of `step` bytes; returns what went through
/// and how it ended.
fn gate(input: &[u8], step: usize) -> (Vec<u8>, Result<(), Stop>) {
    let mut g = HttpGate::default();
    let mut out = vec![];
    for piece in input.chunks(step.max(1)) {
        if let Err(e) = g.feed(piece, &blocked(), &mut out) {
            return (out, Err(e));
        }
    }
    (out, Ok(()))
}

#[test]
fn reads_http_host() {
    let req = b"GET /r/rust HTTP/1.1\r\nUser-Agent: x\r\nHOST: Reddit.com:8080\r\n\r\n";
    assert_eq!(gate(req, 100).1, Err(Stop::Blocked("reddit.com".into())));
    let ok = b"GET / HTTP/1.1\r\nHost: example.org:8080\r\n\r\n";
    assert_eq!(gate(ok, 100), (ok.to_vec(), Ok(())));
}

/// Every request on a connection is checked, however the bytes arrive.
#[test]
fn every_request_is_checked() {
    let allowed = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    let post = "POST /f HTTP/1.1\r\nHost: example.org\r\nContent-Length: 5\r\n\r\nhello";
    let chunked = "POST /c HTTP/1.1\r\nHost: example.org\r\nTransfer-Encoding: chunked\r\n\r\n\
                   5;x=1\r\nhello\r\n0\r\nX-T: 1\r\n\r\n";
    let evil = "GET / HTTP/1.1\r\nHost: old.reddit.com\r\n\r\n";
    for step in [1, 3, 7, 1000] {
        let fine = format!("{allowed}{post}{chunked}{allowed}");
        assert_eq!(
            gate(fine.as_bytes(), step),
            (fine.clone().into_bytes(), Ok(()))
        );
        let (out, end) = gate(format!("{allowed}{post}{evil}{allowed}").as_bytes(), step);
        assert_eq!(end, Err(Stop::Blocked("old.reddit.com".into())));
        assert_eq!(out, format!("{allowed}{post}").into_bytes());
        // After a chunked body, the next request is checked too.
        let (_, end) = gate(format!("{chunked}{evil}").as_bytes(), step);
        assert_eq!(end, Err(Stop::Blocked("old.reddit.com".into())), "{step}");
    }
    // The absolute form names the site too.
    let proxy = "GET http://www.reddit.com/ HTTP/1.1\r\nHost: example.org\r\n\r\n";
    assert_eq!(
        gate(proxy.as_bytes(), 9).1,
        Err(Stop::Blocked("www.reddit.com".into()))
    );
}

/// Requests a server might read differently from the filter are refused.
#[test]
fn ambiguous_requests_are_refused() {
    for bad in [
        "GET / HTTP/1.1\r\n\r\n",                                     // no site
        "GET / HTTP/1.1\r\nHost: a.org\r\nHost: reddit.com\r\n\r\n",  // two
        "GET / HTTP/1.1\r\nHost: a.org\r\n Host: reddit.com\r\n\r\n", // folded
        "GET / HTTP/1.1\r\nHost : a.org\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a.org\nHost: reddit.com\r\n\r\n", // bare LF
        "POST / HTTP/1.1\r\nHost: a.org\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: a.org\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: a.org\r\nContent-Length: +3\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: a.org\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: a.org\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
        "CONNECT reddit.com:443 HTTP/1.1\r\nHost: a.org\r\n\r\n",
        "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n",
        "\x16\x03\x01\x00\x05hello\r\n\r\n",
    ] {
        assert_eq!(gate(bad.as_bytes(), 1000).1, Err(Stop::Invalid), "{bad:?}");
    }
    // A head that never ends.
    let long = format!("GET / HTTP/1.1\r\nX: {}", "a".repeat(MAX_HTTP_HEAD + 10));
    assert_eq!(gate(long.as_bytes(), 1000).1, Err(Stop::Invalid));
}

#[test]
fn chunk_size_and_chunk_end_boundaries() {
    let chunked_head =
        "POST /c HTTP/1.1\r\nHost: example.org\r\nTransfer-Encoding: chunked\r\n\r\n";

    // Chunk-size line of exact length MAX_HTTP_LINE is accepted when CRLF arrives together,
    // and MAX_HTTP_LINE - 1 is accepted even under 1-byte fragmentation (since the pending
    // buffer holds the line plus the leading '\r' before '\n' arrives).
    let exact_line = format!("1;{}", "a".repeat(MAX_HTTP_LINE - 2));
    assert_eq!(exact_line.len(), MAX_HTTP_LINE);
    let ok_exact = format!("{chunked_head}{exact_line}\r\nx\r\n0\r\n\r\n");
    assert_eq!(
        gate(ok_exact.as_bytes(), ok_exact.len()),
        (ok_exact.as_bytes().to_vec(), Ok(()))
    );
    let frag_line = format!("1;{}", "a".repeat(MAX_HTTP_LINE - 3));
    assert_eq!(frag_line.len(), MAX_HTTP_LINE - 1);
    let ok_frag = format!("{chunked_head}{frag_line}\r\nx\r\n0\r\n\r\n");
    for step in [1, 31, ok_frag.len()] {
        assert_eq!(
            gate(ok_frag.as_bytes(), step),
            (ok_frag.as_bytes().to_vec(), Ok(())),
            "step={step}"
        );
    }

    // Chunk-size line exceeding MAX_HTTP_LINE is rejected (both terminated and unterminated).
    let too_long_line = format!("1;{}", "a".repeat(MAX_HTTP_LINE - 1));
    assert_eq!(too_long_line.len(), MAX_HTTP_LINE + 1);
    let terminated = format!("{chunked_head}{too_long_line}\r\nx\r\n0\r\n\r\n");
    assert_eq!(gate(terminated.as_bytes(), 1000).1, Err(Stop::Invalid));
    let unterminated = format!("{chunked_head}{too_long_line}");
    assert_eq!(gate(unterminated.as_bytes(), 1000).1, Err(Stop::Invalid));

    // Malformed chunk-size lines (bare CR, bare LF, NUL, empty, overflow) are rejected.
    for bad_line in [
        "\r\n",
        ";ext=1\r\n",
        "1\r;ext=1\r\n",
        "1\n;ext=1\r\n",
        "1;x=\0\r\n",
        "fffffffffffffffff\r\n",
    ] {
        let req = format!("{chunked_head}{bad_line}");
        assert_eq!(
            gate(req.as_bytes(), 1000).1,
            Err(Stop::Invalid),
            "bad_line={bad_line:?}"
        );
    }

    // Malformed chunk-end terminator rejects and preserves prior forwarded bytes.
    let bad_end = format!("{chunked_head}5\r\nhelloXX");
    let (out, res) = gate(bad_end.as_bytes(), 3);
    assert_eq!(res, Err(Stop::Invalid));
    assert_eq!(out, format!("{chunked_head}5\r\nhello").into_bytes());
}

#[test]
fn trailer_limits_and_validation_boundaries() {
    let chunked_prefix =
        "POST /c HTTP/1.1\r\nHost: example.org\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n";

    // Build trailers whose cumulative line lengths equal MAX_HTTP_HEAD exactly.
    let line_len = 1024;
    let count = MAX_HTTP_HEAD / line_len;
    assert_eq!(count * line_len, MAX_HTTP_HEAD);
    let trailer_line = format!("X-T: {}", "b".repeat(line_len - 5));
    assert_eq!(trailer_line.len(), line_len);
    let exact_trailers = format!("{trailer_line}\r\n").repeat(count);
    let next_blocked = "GET / HTTP/1.1\r\nHost: reddit.com\r\n\r\n";
    let req_ok = format!("{chunked_prefix}{exact_trailers}\r\n");
    assert_eq!(
        gate(req_ok.as_bytes(), 512),
        (req_ok.as_bytes().to_vec(), Ok(()))
    );
    // The request immediately following the max-sized trailer section is still checked.
    let (out, res) = gate(format!("{req_ok}{next_blocked}").as_bytes(), 512);
    assert_eq!(res, Err(Stop::Blocked("reddit.com".into())));
    assert_eq!(out, req_ok.into_bytes());

    // Cumulative trailer length of MAX_HTTP_HEAD + 1 is rejected.
    let req_over = format!("{chunked_prefix}{exact_trailers}A:1\r\n\r\n");
    assert_eq!(gate(req_over.as_bytes(), 1024).1, Err(Stop::Invalid));

    // Single trailer line exceeding MAX_HTTP_LINE is rejected.
    let long_trailer = format!("X: {}", "c".repeat(MAX_HTTP_LINE - 2));
    assert_eq!(long_trailer.len(), MAX_HTTP_LINE + 1);
    let req_long_line = format!("{chunked_prefix}{long_trailer}\r\n\r\n");
    assert_eq!(gate(req_long_line.as_bytes(), 1024).1, Err(Stop::Invalid));

    // Invalid trailer syntax or control characters are rejected.
    for bad_trailer in [
        "NoColonHere\r\n\r\n",
        " Folded: value\r\n\r\n",
        "Bad Name: value\r\n\r\n",
        "X-T: bad\0value\r\n\r\n",
        "X-T: bare\rvalue\r\n\r\n",
        "X-T: bare\nvalue\r\n\r\n",
    ] {
        let req = format!("{chunked_prefix}{bad_trailer}");
        assert_eq!(
            gate(req.as_bytes(), 1000).1,
            Err(Stop::Invalid),
            "bad_trailer={bad_trailer:?}"
        );
    }
}

#[test]
fn header_and_body_framing_boundaries() {
    // Duplicate identical Content-Length headers are accepted and forward the body.
    let dup_cl = "POST / HTTP/1.1\r\nHost: example.org\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello";
    assert_eq!(
        gate(dup_cl.as_bytes(), 7),
        (dup_cl.as_bytes().to_vec(), Ok(()))
    );

    // HTTP/1.0 with valid Host and Content-Length is accepted.
    let http10 = "POST / HTTP/1.0\r\nHost: example.org\r\nContent-Length: 2\r\n\r\nok";
    assert_eq!(
        gate(http10.as_bytes(), 5),
        (http10.as_bytes().to_vec(), Ok(()))
    );

    // IPv6 literal host with port is accepted.
    let ipv6 = "GET / HTTP/1.1\r\nHost: [::1]:8080\r\n\r\n";
    assert_eq!(
        gate(ipv6.as_bytes(), 100),
        (ipv6.as_bytes().to_vec(), Ok(()))
    );

    // Userinfo in absolute-URI authority still resolves to the blocked host.
    let userinfo = "GET http://user:pass@reddit.com:80/path HTTP/1.1\r\nHost: example.org\r\n\r\n";
    assert_eq!(
        gate(userinfo.as_bytes(), 100).1,
        Err(Stop::Blocked("reddit.com".into()))
    );

    // Framing edge cases that must fail closed.
    for bad in [
        "GET / HTTP/1.1\r\nHost: example.org\r\nX-Nul: a\0b\r\n\r\n",
        "GET /\0 HTTP/1.1\r\nHost: example.org\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: example.org\rX-Bare: 1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: \r\n\r\n",
        "GET http:///path HTTP/1.1\r\nHost: example.org\r\n\r\n",
        "POST / HTTP/1.0\r\nHost: example.org\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: example.org\r\nContent-Length: \r\n\r\n",
        "GET / HTTP/1.1 extra\r\nHost: example.org\r\n\r\n",
    ] {
        assert_eq!(gate(bad.as_bytes(), 1000).1, Err(Stop::Invalid), "{bad:?}");
    }
}

/// WebSocket is followed only when the server agrees; other upgrades
/// (h2c) are taken out of the request.
#[test]
fn upgrades() {
    let ws = "GET /chat HTTP/1.1\r\nHost: example.org\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    let evil = "GET / HTTP/1.1\r\nHost: reddit.com\r\n\r\n";
    let mut g = HttpGate::default();
    let mut out = vec![];
    g.feed(format!("{ws}{evil}").as_bytes(), &blocked(), &mut out)
        .unwrap();
    assert_eq!(out, ws.as_bytes());
    assert!(g.awaiting_upgrade());
    // Refused by the server: the next request is checked.
    let mut more = vec![];
    let end = g.upgrade_answered(false, &blocked(), &mut more);
    assert_eq!(end, Err(Stop::Blocked("reddit.com".into())));
    assert!(more.is_empty());
    // Accepted: what follows is WebSocket data.
    let mut g = HttpGate::default();
    let mut out = vec![];
    g.feed(
        format!("{ws}\x01\x05hello").as_bytes(),
        &blocked(),
        &mut out,
    )
    .unwrap();
    g.upgrade_answered(true, &blocked(), &mut out).unwrap();
    assert_eq!(out, format!("{ws}\x01\x05hello").as_bytes());
    // Not on a connection that was used already.
    let first = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    assert_eq!(
        gate(format!("{first}{ws}").as_bytes(), 1000).1,
        Err(Stop::Invalid)
    );
    // h2c is dropped from the request.
    let h2c = "GET / HTTP/1.1\r\nHost: example.org\r\nConnection: Upgrade, HTTP2-Settings\r\n\
               Upgrade: h2c\r\nHTTP2-Settings: AAMAAABkAAQAAP__\r\n\r\n";
    let (out, end) = gate(h2c.as_bytes(), 1000);
    assert_eq!(end, Ok(()));
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("h2c") && !out.contains("AAMA") && out.ends_with("\r\n\r\n"));
}

#[test]
fn suffix_matching() {
    let set: HashSet<String> = ["reddit.com".to_string()].into();
    assert!(is_blocked("reddit.com", &set));
    assert!(is_blocked("old.reddit.com.", &set));
    assert!(!is_blocked("notreddit.com", &set));
    assert!(!is_blocked("com", &set));
}

#[test]
fn matched_domain_normalizes_subdomains_case_and_trailing_dots() {
    let set: HashSet<String> = [
        "reddit.com".to_string(),
        "news.ycombinator.com".to_string(),
        "example.com".to_string(),
        "sub.example.com".to_string(),
    ]
    .into();
    assert_eq!(matched_domain("reddit.com", &set), Some("reddit.com"));
    assert_eq!(
        matched_domain("WWW.Old.Reddit.Com.", &set),
        Some("reddit.com")
    );
    assert_eq!(
        matched_domain("news.ycombinator.com", &set),
        Some("news.ycombinator.com")
    );
    assert_eq!(matched_domain("ycombinator.com", &set), None);
    // Most specific configured rule wins when both parent and subdomain are configured.
    assert_eq!(
        matched_domain("a.sub.example.com", &set),
        Some("sub.example.com")
    );
    assert_eq!(
        matched_domain("other.example.com", &set),
        Some("example.com")
    );
    assert_eq!(matched_domain("notreddit.com", &set), None);
}

/// A request whose site doesn't lead where the connection goes is refused,
/// on later requests too.
#[test]
fn requests_must_reach_their_site() {
    struct OnlyExample;
    impl Sites for OnlyExample {
        fn blocked(&self, host: &str) -> bool {
            host == "reddit.com"
        }
        fn reaches(&self, host: &str) -> bool {
            host == "example.org"
        }
    }
    let ok = "GET / HTTP/1.1\r\nHost: example.org\r\n\r\n";
    let elsewhere = "GET / HTTP/1.1\r\nHost: other.example\r\n\r\n";
    let mut g = HttpGate::default();
    let mut out = vec![];
    g.feed(ok.as_bytes(), &OnlyExample, &mut out).unwrap();
    assert_eq!(g.first_hosts(), ["example.org"]);
    let end = g.feed(elsewhere.as_bytes(), &OnlyExample, &mut out);
    assert_eq!(end, Err(Stop::Invalid));
    assert_eq!(out, ok.as_bytes());
    // Absolute form counts too.
    let mut g = HttpGate::default();
    let sneaky = "GET http://other.example/ HTTP/1.1\r\nHost: example.org\r\n\r\n";
    assert_eq!(
        g.feed(sneaky.as_bytes(), &OnlyExample, &mut vec![]),
        Err(Stop::Invalid)
    );
}

#[test]
fn block_page_renders_metadata_and_escapes_dynamic_text() {
    let now = 1_700_000_000.0;
    let meta = BlockMeta {
        block_name: "Deep <Focus> & \"Work\" '24".into(),
        unblock_at: Some(now + 45.0 * 60.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let resp = block_page("old.reddit.com.<script>", Some(&meta), now);
    assert!(resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    let (headers, body) = resp.split_once("\r\n\r\n").unwrap();
    let expected_len = format!("Content-Length: {}", body.len());
    assert!(headers.contains(&expected_len));
    assert!(
        body.contains("<span class=host>old.<wbr>reddit.<wbr>com.<wbr>script</span> can wait.")
    );
    assert!(!body.contains("<script>"));
    assert!(body.contains("<b>Deep &lt;Focus&gt; &amp; &quot;Work&quot; &#39;24</b>"));
    assert!(!body.contains("Deep <Focus>"));
    assert!(body.contains("<span class=remaining>45 min</span><span class=until>until "));
    assert!(body.contains("--left:75.0"));
    assert!(body.contains("take a break in DeepWork"));
    assert!(body.contains("still be there when your block ends"));
    // Accessible: a language, and a drawing that screen readers skip.
    assert!(body.contains("<html lang=\"en\">"));
    assert!(body.contains("<svg viewBox=\"0 0 240 240\" aria-hidden=\"true\">"));
}

#[test]
fn block_page_omits_break_hint_when_unavailable_and_falls_back_without_meta() {
    let now = 1_700_000_000.0;
    let meta = BlockMeta {
        block_name: "Strict Focus".into(),
        unblock_at: Some(now + 120.0),
        break_available: false,
        ..BlockMeta::default()
    };
    let with_meta = block_page("news.ycombinator.com", Some(&meta), now);
    assert!(with_meta.contains("Blocked by DeepWork &middot; <b>Strict Focus</b>"));
    assert!(with_meta.contains("<span class=remaining>2 min</span>"));
    assert!(!with_meta.contains("take a break"));

    let fallback = block_page("www.example.com", None, now);
    assert!(fallback.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(fallback.contains("<span class=host>example.<wbr>com</span> can wait."));
    assert!(fallback.contains("Blocked by DeepWork</footer>"));
    assert!(fallback.contains("<circle class=dot"));
    assert!(!fallback.contains("<span class=remaining>"));
    assert!(!fallback.contains("take a break"));
    assert!(block_page("", None, now).contains("<span class=host>This site</span> can wait."));
}

#[test]
fn block_page_includes_wcag_viewport_tokens_and_reflow_styles() {
    let now = 1_700_000_000.0;
    let resp = block_page(
        "very-long-unbroken-subdomain-hostname.example.com",
        None,
        now,
    );
    let (_, body) = resp.split_once("\r\n\r\n").unwrap();
    assert!(body.contains("<meta name=viewport content=\"width=device-width,initial-scale=1\">"));
    assert!(body.contains("<main>"));
    assert!(body.contains("<footer>"));
    // Shared color tokens and rem-based responsive typography/reflow rules are embedded.
    assert!(body.contains("--block-fg: #ffffff;"));
    assert!(body.contains("--block-footer: #d4d1ff;"));
    assert!(body.contains("font: 1.125rem/1.5"));
    assert!(body.contains("overflow-wrap: anywhere;"));
    assert!(body.contains("max-width: 100%;"));
}

#[test]
fn the_block_page_ring_shows_hours_and_days_briefly() {
    let hour = 3600.0;
    assert_eq!(format_remaining(1.0), "1 min");
    assert_eq!(format_remaining(1.5 * hour), "1h 30m");
    assert_eq!(format_remaining(47.0 * hour), "47h 0m");
    assert_eq!(format_remaining(50.0 * hour), "2d 2h");
}

fn allowlist_rule(id: &str, domains: &[&str], meta: BlockMeta) -> AllowlistRule {
    AllowlistRule {
        id: id.into(),
        domains: domains.iter().map(|&d| d.to_string()).collect(),
        meta,
    }
}

#[test]
fn block_meta_merge_uses_longest_unblock_and_conservative_break() {
    let mut a = BlockMeta {
        block_name: "Short".into(),
        unblock_at: Some(1_700_001_000.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let b = BlockMeta {
        block_name: "Long".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: false,
        ..BlockMeta::default()
    };
    a.merge(&b);
    assert_eq!(a.block_name, "Long");
    assert_eq!(a.unblock_at, Some(1_700_003_600.0));
    assert!(!a.break_available);

    // Shorter unblock does not replace owner, and false break_available stays false.
    let c = BlockMeta {
        block_name: "Shorter".into(),
        unblock_at: Some(1_700_002_000.0),
        break_available: true,
        ..BlockMeta::default()
    };
    a.merge(&c);
    assert_eq!(a.block_name, "Long");
    assert_eq!(a.unblock_at, Some(1_700_003_600.0));
    assert!(!a.break_available);

    // None unblock_at is replaced by Some(_).
    let mut indefinite = BlockMeta {
        block_name: "No End".into(),
        unblock_at: None,
        break_available: true,
        ..BlockMeta::default()
    };
    indefinite.merge(&c);
    assert_eq!(indefinite.block_name, "Shorter");
    assert_eq!(indefinite.unblock_at, Some(1_700_002_000.0));
    assert!(indefinite.break_available);
}

#[test]
fn block_page_renders_single_and_merged_allowlist_metadata() {
    let now = 1_700_000_000.0;
    let mut single = BlockMeta {
        block_name: "Study Allowlist".into(),
        unblock_at: Some(now + 30.0 * 60.0),
        break_available: true,
        ..BlockMeta::default()
    };
    let page = block_page("news.example", Some(&single), now);
    assert!(page.contains("news.<wbr>example"));
    assert!(page.contains("<b>Study Allowlist</b>"));
    assert!(page.contains("30 min"));
    assert!(page.contains("take a break in DeepWork"));

    let strict_longer = BlockMeta {
        block_name: "Exam Allowlist".into(),
        unblock_at: Some(now + 90.0 * 60.0),
        break_available: false,
        ..BlockMeta::default()
    };
    single.merge(&strict_longer);
    let merged_page = block_page("news.example", Some(&single), now);
    assert!(merged_page.contains("<b>Exam Allowlist</b>"));
    assert!(merged_page.contains("1h 30m"));
    assert!(!merged_page.contains("take a break"));
}

#[test]
fn webfilter_allowlist_and_intersection_rules() {
    let meta = BlockMeta {
        block_name: "Focus".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: true,
        ..BlockMeta::default()
    };
    // Empty allowlist blocks everything.
    let block_all = WebRules {
        blocked: HashSet::new(),
        allowlists: vec![allowlist_rule("empty", &[], meta.clone())],
    };
    assert!(block_all.is_active());
    assert!(block_all.is_blocked("docs.rs"));
    assert!(block_all.is_blocked("example.org"));

    // Single allowlist permits listed domains and subdomains, denies everything else.
    let single = WebRules {
        blocked: HashSet::new(),
        allowlists: vec![allowlist_rule(
            "single",
            &["docs.rs", "rust-lang.org"],
            meta.clone(),
        )],
    };
    assert!(!single.is_blocked("docs.rs"));
    assert!(!single.is_blocked("api.docs.rs."));
    assert!(!single.is_blocked("www.rust-lang.org"));
    assert!(single.is_blocked("notdocs.rs"));
    assert!(single.is_blocked("reddit.com"));

    // Concurrent allowlists + deny set: fail-closed intersection.
    let multi = WebRules {
        blocked: ["ads.docs.rs".into(), "github.com".into()].into(),
        allowlists: vec![
            allowlist_rule("a", &["docs.rs", "github.com"], meta.clone()),
            allowlist_rule("b", &["sub.docs.rs", "github.com"], meta),
        ],
    };
    assert!(!multi.is_blocked("sub.docs.rs"));
    assert!(!multi.is_blocked("a.sub.docs.rs"));
    assert!(multi.is_blocked("docs.rs"), "not in second allowlist");
    assert!(multi.is_blocked("ads.docs.rs"), "explicitly denied");
    assert!(multi.is_blocked("github.com"), "deny overrides allowlist");
}

#[test]
fn block_page_renders_escaped_custom_message_and_falls_back_to_default() {
    let now = 1_700_000_000.0;
    let custom = BlockMeta {
        block_id: "b1".into(),
        block_name: "Milestone".into(),
        unblock_at: Some(now + 600.0),
        break_available: false,
        message: Some("Ship <v2> & stay \"sharp\"".into()),
        redirect_url: None,
    };
    let html = block_page("reddit.com", Some(&custom), now);
    assert!(html.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(html.contains("<p class=quote>Ship &lt;v2&gt; &amp; stay &quot;sharp&quot;</p>"));
    assert!(!html.contains("still be there"));

    let blank = BlockMeta {
        block_name: "Milestone".into(),
        message: Some("   ".into()),
        ..BlockMeta::default()
    };
    let fallback = block_page("reddit.com", Some(&blank), now);
    assert!(fallback.contains("still be there"));
}

#[test]
fn block_meta_merge_preserves_winning_owner_message_and_redirect() {
    let mut short = BlockMeta {
        block_id: "short-id".into(),
        block_name: "Short".into(),
        unblock_at: Some(1_700_001_000.0),
        break_available: true,
        message: Some("Short msg".into()),
        redirect_url: Some("https://short.example".into()),
    };
    let long = BlockMeta {
        block_id: "long-id".into(),
        block_name: "Long".into(),
        unblock_at: Some(1_700_003_600.0),
        break_available: false,
        message: Some("Long msg".into()),
        redirect_url: Some("https://long.example".into()),
    };
    short.merge(&long);
    assert_eq!(short.block_id, "long-id");
    assert_eq!(short.block_name, "Long");
    assert_eq!(short.message.as_deref(), Some("Long msg"));
    assert_eq!(short.redirect_url.as_deref(), Some("https://long.example"));
}

#[test]
fn block_response_redirects_when_safe_and_prevents_redirect_loops() {
    let now = 1_700_000_000.0;
    let rules = WebRules {
        blocked: ["reddit.com".into(), "distracting.example".into()].into(),
        allowlists: vec![],
    };

    // Safe unblocked redirect target returns 302 Found with Cache-Control: no-store.
    let meta_ok = BlockMeta {
        block_name: "Work".into(),
        message: Some("Back to work".into()),
        redirect_url: Some("https://tasks.example.com/today".into()),
        ..BlockMeta::default()
    };
    let resp = block_response("reddit.com", Some(&meta_ok), &rules, now);
    assert!(resp.starts_with("HTTP/1.1 302 Found\r\n"));
    assert!(resp.contains("Location: https://tasks.example.com/today\r\n"));
    assert!(resp.contains("Cache-Control: no-store\r\n"));
    assert!(resp.contains("Content-Length: 0\r\n"));

    // Redirect target that is itself blocked falls back to 403 block page (no loop).
    let meta_loop = BlockMeta {
        block_name: "Work".into(),
        message: Some("Avoid loops".into()),
        redirect_url: Some("https://sub.distracting.example/feed".into()),
        ..BlockMeta::default()
    };
    let loop_resp = block_response("reddit.com", Some(&meta_loop), &rules, now);
    assert!(loop_resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    assert!(loop_resp.contains("<p class=quote>Avoid loops</p>"));

    // Redirect target excluded by an active allowlist also falls back to 403.
    let allow_rules = WebRules {
        blocked: HashSet::new(),
        allowlists: vec![allowlist_rule(
            "docs",
            &["docs.rs"],
            BlockMeta {
                block_name: "Docs".into(),
                ..BlockMeta::default()
            },
        )],
    };
    let allow_loop = block_response("reddit.com", Some(&meta_ok), &allow_rules, now);
    assert!(allow_loop.starts_with("HTTP/1.1 403 Forbidden\r\n"));

    // Unsafe scheme or header injection falls back to 403.
    let meta_unsafe = BlockMeta {
        block_name: "Work".into(),
        redirect_url: Some("javascript:alert(1)".into()),
        ..BlockMeta::default()
    };
    let unsafe_resp = block_response("reddit.com", Some(&meta_unsafe), &rules, now);
    assert!(unsafe_resp.starts_with("HTTP/1.1 403 Forbidden\r\n"));
}
