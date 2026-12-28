//! Client-side HTTPS domain list validation and fetching.
//!
//! Used by `deepworkctl` and the GTK4 GUI to download and parse remote blocklists
//! on demand without adding HTTP/TLS client dependencies to `deepwork-daemon`.
//! The daemon itself never calls this module.

use std::io::Read;
use std::net::{IpAddr, Ipv6Addr, ToSocketAddrs};
use std::process::{Command, Stdio};

use super::parse_domain_list;

/// Maximum response size accepted from a remote list URL (8 MiB).
pub const MAX_REMOTE_LIST_BYTES: usize = 8 * 1024 * 1024;
/// Maximum character length accepted for a remote list URL.
pub const MAX_REMOTE_URL_CHARS: usize = 2048;
/// Maximum HTTP redirect hops followed when fetching a remote list.
const MAX_REDIRECTS: usize = 3;

/// Parsed and validated `https://` URL for a remote domain list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRemoteUrl {
    pub normalized: String,
    pub host: String,
    pub port: u16,
}

/// Result of fetching and parsing a remote domain list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteListFetch {
    pub domains: Vec<String>,
    pub skipped: usize,
    pub bytes_read: usize,
}

/// Returns `true` if `ip` is a private, loopback, link-local, unspecified,
/// broadcast, multicast, or other non-public address that client-side URL
/// fetches must refuse.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b & 0xfe) == 18)
                || a >= 240
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ipv6_link_local(v6)
                || is_ipv6_unique_local(v6)
                || is_ipv6_documentation(v6)
        }
    }
}

fn is_ipv6_link_local(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

fn is_ipv6_unique_local(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xfe00) == 0xfc00
}

fn is_ipv6_documentation(v6: Ipv6Addr) -> bool {
    let segs = v6.segments();
    segs[0] == 0x2001 && segs[1] == 0x0db8
}

fn is_forbidden_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "local"
        || lower.ends_with(".local")
}

/// Validate a remote blocklist URL before saving or fetching.
///
/// Requires an `https://` URL with a valid host, no embedded credentials, no
/// whitespace or control characters, and refuses `localhost`, `.local`, and
/// literal private, loopback, or link-local IP addresses.
pub fn validate_remote_list_url(raw: &str) -> Result<ParsedRemoteUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty".into());
    }
    if trimmed.chars().count() > MAX_REMOTE_URL_CHARS {
        return Err(format!(
            "URL is too long (maximum {MAX_REMOTE_URL_CHARS} characters)"
        ));
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("URL cannot contain spaces or control characters".into());
    }

    let Some(sep) = trimmed.find("://") else {
        return Err("Remote list URL must start with https://".into());
    };
    let scheme = &trimmed[..sep];
    if !scheme.eq_ignore_ascii_case("https") {
        return Err("Remote list URL must use https://".into());
    }

    let rest = &trimmed[sep + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("Remote list URL must include a host name".into());
    }
    if authority.contains('@') {
        return Err("Remote list URL cannot contain embedded credentials".into());
    }

    let (host, port) = parse_authority(authority)?;
    if host.is_empty() {
        return Err("Remote list URL must include a host name".into());
    }
    if is_forbidden_hostname(&host) {
        return Err(format!("Refusing to fetch from local address “{host}”"));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(format!(
                "Refusing to fetch from private, loopback, or link-local address “{ip}”"
            ));
        }
    } else if !is_valid_hostname(&host) {
        return Err(format!("Invalid host name “{host}” in URL"));
    }

    let normalized = format!("https://{rest}");
    Ok(ParsedRemoteUrl {
        normalized,
        host,
        port,
    })
}

fn parse_authority(authority: &str) -> Result<(String, u16), String> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some(end) = after_bracket.find(']') else {
            return Err("Unclosed IPv6 address in URL".into());
        };
        let host = &after_bracket[..end];
        let tail = &after_bracket[end + 1..];
        let port = if tail.is_empty() {
            443
        } else if let Some(port_str) = tail.strip_prefix(':') {
            parse_port(port_str)?
        } else {
            return Err("Invalid port syntax in URL".into());
        };
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(format!("Invalid IPv6 address “[{host}]” in URL"));
        }
        return Ok((host.to_ascii_lowercase(), port));
    }

    if let Some(colon) = authority.rfind(':') {
        let host = &authority[..colon];
        let port = parse_port(&authority[colon + 1..])?;
        Ok((host.to_ascii_lowercase(), port))
    } else {
        Ok((authority.to_ascii_lowercase(), 443))
    }
}

fn parse_port(port_str: &str) -> Result<u16, String> {
    if port_str.is_empty() {
        return Err("Empty port in URL".into());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("Invalid port “{port_str}” in URL"))?;
    if port == 0 {
        return Err("Port 0 is not allowed in URL".into());
    }
    Ok(port)
}

fn is_valid_hostname(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    if h.is_empty() || h.len() > 253 {
        return false;
    }
    h.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Resolve `parsed.host` and verify that none of the resolved IP addresses are
/// private, loopback, or link-local, returning the first safe IP to pin the
/// request to.
fn resolve_safe_ip(parsed: &ParsedRemoteUrl) -> Result<IpAddr, String> {
    if let Ok(ip) = parsed.host.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(format!(
                "Refusing to fetch from private, loopback, or link-local address “{ip}”"
            ));
        }
        return Ok(ip);
    }
    let addrs: Vec<IpAddr> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("Could not resolve “{}”: {e}", parsed.host))?
        .map(|a| a.ip())
        .collect();
    if addrs.is_empty() {
        return Err(format!("No IP addresses found for “{}”", parsed.host));
    }
    for &ip in &addrs {
        if is_forbidden_ip(ip) {
            return Err(format!(
                "Refusing to fetch “{}”: resolved to private, loopback, or link-local address {ip}",
                parsed.host
            ));
        }
    }
    Ok(addrs[0])
}

/// Read up to `max_bytes` from `reader`, returning an error if the stream
/// exceeds the byte limit.
pub fn read_bounded<R: Read>(reader: R, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut limited = reader.take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "Remote list exceeds the {} MiB size limit",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(buf)
}

fn format_resolve_entry(host: &str, port: u16, ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{host}:{port}:{v4}"),
        IpAddr::V6(v6) => format!("{host}:{port}:[{v6}]"),
    }
}

/// Fetch a remote `https://` domain list using the system `curl` binary with
/// pinned DNS resolution, strict HTTPS/TLS 1.2 enforcement, and a bounded body
/// size, then parse it with [`parse_domain_list`].
pub fn fetch_remote_domain_list(url: &str) -> Result<RemoteListFetch, String> {
    let bytes = fetch_remote_bytes(url, MAX_REMOTE_LIST_BYTES)?;
    let bytes_read = bytes.len();
    let text = String::from_utf8_lossy(&bytes);
    let (domains, skipped) = parse_domain_list(&text);
    Ok(RemoteListFetch {
        domains,
        skipped,
        bytes_read,
    })
}

/// Download raw bytes from a validated `https://` URL, following up to
/// [`MAX_REDIRECTS`] `https://` redirects while validating every hop against
/// private, loopback, and link-local addresses.
pub fn fetch_remote_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut current_url = url.to_string();
    for hop in 0..=MAX_REDIRECTS {
        let parsed = validate_remote_list_url(&current_url)?;
        let safe_ip = resolve_safe_ip(&parsed)?;
        let resolve_arg = format_resolve_entry(&parsed.host, parsed.port, safe_ip);

        // Fetch headers + body separately? We use `--dump-header -`? Simpler:
        // write response status + redirect location via `-w`? No, `-w` appends
        // to stdout. Instead, check redirect via `--max-redirs 0` and `-i`?
        // Using `-D <none>` isn't portable, so use `--max-redirs 0` without `-f`
        // and parse HTTP status/headers via `-sS -i` (only for the small header
        // block, then stream body bounded).
        let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
        let mut command = Command::new(curl_bin);
        command
            .args([
                "--proto",
                "=https",
                "--tlsv1.2",
                "--max-redirs",
                "0",
                "--globoff",
                "--connect-timeout",
                "15",
                "--max-time",
                "60",
                "--silent",
                "--show-error",
                "--include",
                "--resolve",
                &resolve_arg,
                "--",
                &parsed.normalized,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = crate::without_console(&mut command).spawn().map_err(|e| {
            format!(
                "Could not run `{curl_bin}` to fetch remote list: {e}. \
                     Install curl to enable URL refresh."
            )
        })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to capture curl output".to_string())?;
        // Allow up to 64 KiB of HTTP response headers on top of `max_bytes`.
        let header_budget = 64 * 1024;
        let raw_result = read_bounded(stdout, max_bytes.saturating_add(header_budget));
        if raw_result.is_err() {
            let _ = child.kill();
        }
        let output_stderr = child
            .stderr
            .take()
            .map(|mut s| {
                let mut err_buf = String::new();
                let _ = s.read_to_string(&mut err_buf);
                err_buf
            })
            .unwrap_or_default();
        let status = child
            .wait()
            .map_err(|e| format!("Failed waiting for curl: {e}"))?;

        let raw = raw_result?;
        if !status.success() {
            let detail = output_stderr.trim();
            return Err(if detail.is_empty() {
                format!("Download failed (curl exited with {status})")
            } else {
                format!("Download failed: {detail}")
            });
        }

        let (http_status, location, body) = parse_http_response(&raw)?;
        if (300..400).contains(&http_status) {
            let Some(next) = location else {
                return Err(format!(
                    "Server returned redirect HTTP {http_status} without a Location header"
                ));
            };
            if hop == MAX_REDIRECTS {
                return Err(format!("Too many redirects (maximum {MAX_REDIRECTS})"));
            }
            current_url = resolve_redirect_url(&parsed, &next)?;
            continue;
        }
        if !(200..300).contains(&http_status) {
            return Err(format!("Server returned HTTP {http_status}"));
        }
        if body.len() > max_bytes {
            return Err(format!(
                "Remote list exceeds the {} MiB size limit",
                max_bytes / (1024 * 1024)
            ));
        }
        return Ok(body.to_vec());
    }
    Err(format!("Too many redirects (maximum {MAX_REDIRECTS})"))
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Option<String>, &[u8]), String> {
    let mut rest = raw;
    loop {
        let (header_end, sep_len) = find_header_end(rest)
            .ok_or_else(|| "Malformed HTTP response from server".to_string())?;
        let header_bytes = &rest[..header_end];
        let after = &rest[header_end + sep_len..];
        let header_str = String::from_utf8_lossy(header_bytes);
        let mut lines = header_str.lines();
        let status_line = lines
            .next()
            .ok_or_else(|| "Empty HTTP response from server".to_string())?;
        let code: u16 = status_line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| format!("Unexpected HTTP status line: {status_line}"))?;
        // Skip 1xx informational responses (e.g. 100 Continue).
        if (100..200).contains(&code) {
            rest = after;
            continue;
        }
        let mut location = None;
        for line in lines {
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("location")
            {
                location = Some(val.trim().to_string());
            }
        }
        return Ok((code, location, after));
    }
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    for i in 0..buf.len() {
        if buf[i..].starts_with(b"\r\n\r\n") {
            return Some((i, 4));
        }
        if buf[i..].starts_with(b"\n\n") {
            return Some((i, 2));
        }
    }
    None
}

fn resolve_redirect_url(base: &ParsedRemoteUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.contains("://") {
        return Ok(loc.to_string());
    }
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(format!("https://{rest}"));
    }
    let host_part = if base.host.contains(':') {
        format!("[{}]", base.host)
    } else {
        base.host.clone()
    };
    let authority = if base.port == 443 {
        host_part
    } else {
        format!("{host_part}:{}", base.port)
    };
    if loc.starts_with('/') {
        Ok(format!("https://{authority}{loc}"))
    } else {
        Ok(format!("https://{authority}/{loc}"))
    }
}
