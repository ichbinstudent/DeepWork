//! Reading the site name of a web connection without decrypting it: the
//! server name (SNI) of a TLS ClientHello, or the `Host` header of plain
//! HTTP. Shared by every platform's web filter.

// Only Linux has a web filter so far.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashSet;
#[cfg(test)]
use std::io::{self, Read};

use deepwork_core::model::{redirect_url_host, validate_redirect_url};
use deepwork_core::{format_duration, format_time};

const MAX_HELLO: usize = 64 * 1024;
const MAX_HTTP_HEAD: usize = 16 * 1024;

/// Active block metadata associated with a blocked domain or allowlist rule.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct BlockMeta {
    pub block_id: String,
    pub block_name: String,
    pub unblock_at: Option<f64>,
    pub break_available: bool,
    pub message: Option<String>,
    pub redirect_url: Option<String>,
}

impl BlockMeta {
    /// Merge `other` into `self` using longest-unblock-wins for owner attribution
    /// and conservative `break_available` (`&&`).
    pub fn merge(&mut self, other: &BlockMeta) {
        let replace_owner = match (self.unblock_at, other.unblock_at) {
            (Some(a), Some(b)) => b > a,
            (None, Some(_)) => true,
            _ => false,
        };
        if replace_owner {
            self.block_id = other.block_id.clone();
            self.block_name = other.block_name.clone();
            self.unblock_at = other.unblock_at;
            self.message = other.message.clone();
            self.redirect_url = other.redirect_url.clone();
        }
        self.break_available &= other.break_available;
    }
}

/// An active website allowlist rule paired with its block identifier and metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct AllowlistRule {
    pub id: String,
    pub domains: HashSet<String>,
    pub meta: BlockMeta,
}

/// A throttled blocked-site refusal recorded by the web filter.
#[derive(Debug, Clone, PartialEq)]
pub struct SiteBlockEvent {
    pub host: String,
    pub meta: Option<BlockMeta>,
}

/// Active website filtering rules: a deny set plus zero or more allowlists
/// (all of which must permit a host when non-empty).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct WebRules {
    pub blocked: HashSet<String>,
    pub allowlists: Vec<AllowlistRule>,
}

impl WebRules {
    pub fn is_active(&self) -> bool {
        !self.blocked.is_empty() || !self.allowlists.is_empty()
    }

    pub fn is_blocked(&self, host: &str) -> bool {
        is_blocked_with(host, &self.blocked, &self.allowlists)
    }
}

/// Return the configured domain in `domains` matching `host` (either `host`
/// itself or a parent domain), after normalizing case and trailing dots.
pub fn matched_domain<'a>(host: &str, domains: &'a HashSet<String>) -> Option<&'a str> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let mut s = host.as_str();
    loop {
        if let Some(domain) = domains.get(s) {
            return Some(domain.as_str());
        }
        let i = s.find('.')?;
        s = &s[i + 1..];
    }
}

/// `example.com` blocks `example.com` and every subdomain.
pub fn is_blocked(host: &str, blocked: &HashSet<String>) -> bool {
    matched_domain(host, blocked).is_some()
}

/// Whether `host` is denied by `blocked` or excluded by any active allowlist
/// in `allowlists` (fail-closed intersection across all allowlists).
pub fn is_blocked_with(
    host: &str,
    blocked: &HashSet<String>,
    allowlists: &[AllowlistRule],
) -> bool {
    if matched_domain(host, blocked).is_some() {
        return true;
    }
    allowlists
        .iter()
        .any(|allowed| matched_domain(host, &allowed.domains).is_none())
}

// ----------------------------------------------------------------------------- TLS

const EXT_SERVER_NAME: usize = 0x0000;
const EXT_ECH: usize = 0xfe0d;

/// Metadata extracted from a TLS ClientHello handshake message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientHelloInfo {
    pub sni: Option<String>,
    pub has_ech: bool,
}

/// Incremental non-blocking TLS ClientHello reader.
///
/// Accumulates raw TLS record bytes across partial reads until either the
/// complete ClientHello handshake message is parsed, a non-ClientHello record
/// is seen, or `MAX_HELLO` is exceeded.
#[derive(Default)]
pub struct ClientHelloReader {
    raw: Vec<u8>,
    hs: Vec<u8>,
    cursor: usize,
}

impl ClientHelloReader {
    pub fn feed(&mut self, chunk: &[u8]) -> Option<ClientHelloInfo> {
        self.raw.extend_from_slice(chunk);
        loop {
            if self.raw.len().saturating_sub(self.cursor) < 5 {
                return None;
            }
            if self.raw[self.cursor] != 0x16 {
                return Some(ClientHelloInfo::default());
            }
            let len =
                u16::from_be_bytes([self.raw[self.cursor + 3], self.raw[self.cursor + 4]]) as usize;
            let record_end = self.cursor + 5 + len;
            if self.raw.len() < record_end {
                if self.raw.len() > MAX_HELLO {
                    return Some(ClientHelloInfo::default());
                }
                return None;
            }
            self.hs
                .extend_from_slice(&self.raw[self.cursor + 5..record_end]);
            self.cursor = record_end;
            if self.hs.len() >= 4 {
                if self.hs[0] != 1 {
                    return Some(ClientHelloInfo::default());
                }
                let need =
                    4 + (u32::from_be_bytes([0, self.hs[1], self.hs[2], self.hs[3]]) as usize);
                if self.hs.len() >= need {
                    return Some(parse_client_hello(&self.hs[..need]));
                }
            }
            if self.cursor > MAX_HELLO {
                return Some(ClientHelloInfo::default());
            }
        }
    }

    pub fn into_raw(self) -> Vec<u8> {
        self.raw
    }
}

/// Read the complete ClientHello (possibly spread over several records).
/// Returns everything read plus the parsed ClientHello metadata.
#[cfg(test)]
pub fn read_client_hello(r: &mut impl Read) -> io::Result<(Vec<u8>, ClientHelloInfo)> {
    let mut raw = Vec::new();
    let mut hs = Vec::new();
    loop {
        let mut header = [0u8; 5];
        r.read_exact(&mut header)?;
        raw.extend_from_slice(&header);
        if header[0] != 0x16 {
            return Ok((raw, ClientHelloInfo::default())); // not a TLS handshake record
        }
        let len = u16::from_be_bytes([header[3], header[4]]) as usize;
        let start = raw.len();
        raw.resize(start + len, 0);
        r.read_exact(&mut raw[start..])?;
        hs.extend_from_slice(&raw[start..]);
        if hs.len() >= 4 {
            if hs[0] != 1 {
                return Ok((raw, ClientHelloInfo::default())); // not a ClientHello
            }
            let need = 4 + (u32::from_be_bytes([0, hs[1], hs[2], hs[3]]) as usize);
            if hs.len() >= need {
                return Ok((raw, parse_client_hello(&hs[..need])));
            }
        }
        if raw.len() > MAX_HELLO {
            return Ok((raw, ClientHelloInfo::default()));
        }
    }
}

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize)
}

/// Extract the `server_name` and `encrypted_client_hello` (`0xfe0d`) presence
/// from a ClientHello handshake message. Fails closed (returns an empty
/// [`ClientHelloInfo`]) if the message or any extension is truncated or
/// malformed.
pub fn parse_client_hello(hs: &[u8]) -> ClientHelloInfo {
    parse_client_hello_inner(hs).unwrap_or_default()
}

fn parse_client_hello_inner(hs: &[u8]) -> Option<ClientHelloInfo> {
    let mut p: usize = 4 + 2 + 32; // handshake header, version, random
    p = p.checked_add(1 + *hs.get(p)? as usize)?; // session id
    p = p.checked_add(2 + u16_at(hs, p)?)?; // cipher suites
    p = p.checked_add(1 + *hs.get(p)? as usize)?; // compression methods
    let ext_len = u16_at(hs, p)?;
    p = p.checked_add(2)?;
    let end = p.checked_add(ext_len)?;
    if end > hs.len() {
        return None;
    }
    let mut info = ClientHelloInfo::default();
    while p < end {
        if end - p < 4 {
            return None;
        }
        let typ = u16_at(hs, p)?;
        let len = u16_at(hs, p + 2)?;
        let next = p.checked_add(4)?.checked_add(len)?;
        if next > end {
            return None;
        }
        let data = &hs[p + 4..next];
        match typ {
            EXT_SERVER_NAME => {
                // server_name: list length (2), then entries of type (1) + length (2) + name
                let list_len = u16_at(data, 0)?;
                let list_end = 2usize.checked_add(list_len)?;
                if list_end != data.len() {
                    return None;
                }
                let mut q = 2;
                while q < list_end {
                    if list_end - q < 3 {
                        return None;
                    }
                    let name_type = data[q];
                    let nl = u16_at(data, q + 1)?;
                    let entry_end = q.checked_add(3)?.checked_add(nl)?;
                    if entry_end > list_end {
                        return None;
                    }
                    if name_type == 0 {
                        if info.sni.is_some() {
                            return None;
                        }
                        let name = std::str::from_utf8(&data[q + 3..entry_end]).ok()?;
                        info.sni = Some(name.to_ascii_lowercase());
                    }
                    q = entry_end;
                }
            }
            EXT_ECH => {
                info.has_ech = true;
            }
            _ => {}
        }
        p = next;
    }
    Some(info)
}

/// What a filter checks a connection's site names against.
pub trait Sites {
    /// Whether `host` is blocked.
    fn blocked(&self, host: &str) -> bool;
    /// Whether a request for `host` may go where the connection goes.
    fn reaches(&self, _host: &str) -> bool {
        true
    }
    /// Called when a non-blocked request for `host` is accepted.
    fn observed(&self, _host: &str) {}
}

impl Sites for HashSet<String> {
    fn blocked(&self, host: &str) -> bool {
        is_blocked(host, self)
    }
}

impl Sites for WebRules {
    fn blocked(&self, host: &str) -> bool {
        self.is_blocked(host)
    }
}

// ----------------------------------------------------------------------------- HTTP

/// Longest chunk-size line or trailer section accepted in a request body.
const MAX_HTTP_LINE: usize = 4 * 1024;

/// Why a plain-HTTP connection must stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// A request for this blocked site.
    Blocked(String),
    /// Not plain HTTP/1.x with a site name, framed in a way that a server
    /// might read differently from the filter (which could hide a request),
    /// or for a site that isn't where the connection goes.
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Gate {
    /// Reading a request head.
    #[default]
    Head,
    /// This many more body bytes.
    Body(u64),
    /// Reading a chunk-size line.
    ChunkSize,
    /// This many more bytes of chunk data.
    ChunkData(u64),
    /// The line break after chunk data.
    ChunkEnd,
    /// Trailer lines after the last chunk.
    Trailers,
    /// The request asked to switch to WebSocket; the server's answer decides
    /// what the rest of the connection is.
    AwaitUpgrade,
    /// Switched to WebSocket: the rest belongs to the same site.
    Open,
}

/// Checks every request on a plain-HTTP connection, not just the first: a
/// client could otherwise ask for an allowed site and then for a blocked
/// one over the same connection. Requests are delimited the way servers
/// delimit them, and anything ambiguous closes the connection, so no
/// request reaches the server without being checked.
#[derive(Debug, Default)]
pub struct HttpGate {
    state: Gate,
    /// Bytes from the client not processed yet.
    pending: Vec<u8>,
    /// Whether a request went through already.
    started: bool,
    /// The current request asks to switch to WebSocket.
    upgrade: bool,
    /// Size of the current request's trailer section so far.
    trailers: usize,
    /// Site names of the first request.
    first_hosts: Vec<String>,
}

/// A parsed request head.
struct Head {
    /// The head to forward (without upgrades other than WebSocket).
    bytes: Vec<u8>,
    /// Every name the request gives for its site.
    hosts: Vec<String>,
    body: Body,
    websocket: bool,
}

enum Body {
    Length(u64),
    Chunked,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A host name without its port, keeping IPv6 literals intact.
fn host_of(authority: &str) -> String {
    let a = authority.trim();
    let a = a.rsplit_once('@').map_or(a, |(_, h)| h);
    if a.starts_with('[') {
        return a.split(']').next().unwrap_or(a).to_string() + "]";
    }
    a.split(':').next().unwrap_or(a).to_ascii_lowercase()
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

struct RequestLine<'a> {
    target: &'a str,
    version: &'a str,
}

struct FilteredHeaders<'a> {
    bytes: Vec<u8>,
    lengths: Vec<&'a str>,
    encodings: Vec<&'a str>,
    websocket: bool,
}

enum Step {
    Consumed(usize),
    NeedMore,
}

/// Validate UTF-8, CRLF framing, and absence of NUL or bare CR/LF bytes,
/// returning the request line and header lines.
fn split_head_lines(head: &[u8]) -> Result<(&str, Vec<&str>), Stop> {
    let text = std::str::from_utf8(head).map_err(|_| Stop::Invalid)?;
    let body = text.strip_suffix("\r\n\r\n").ok_or(Stop::Invalid)?;
    if body.bytes().any(|b| b == 0) {
        return Err(Stop::Invalid);
    }
    let mut lines = body.split("\r\n");
    let request_line = lines.next().ok_or(Stop::Invalid)?;
    let header_lines: Vec<&str> = lines.collect();
    // Bare CR or LF would split lines differently for some servers.
    if request_line.contains(['\r', '\n']) || header_lines.iter().any(|l| l.contains(['\r', '\n']))
    {
        return Err(Stop::Invalid);
    }
    Ok((request_line, header_lines))
}

/// Parse an HTTP/1.x request line, rejecting `CONNECT` tunnels and unsupported versions.
fn parse_request_line(request_line: &str) -> Result<RequestLine<'_>, Stop> {
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Stop::Invalid);
    };
    // CONNECT would turn the connection into a tunnel the filter can't see into.
    if !is_token(method) || method.eq_ignore_ascii_case("CONNECT") || target.is_empty() {
        return Err(Stop::Invalid);
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(Stop::Invalid);
    }
    Ok(RequestLine { target, version })
}

/// Extract the authority host from an absolute-form target (`http://site/` or
/// `https://site/`), which servers go by instead of `Host`.
fn absolute_uri_host(target: &str) -> Option<String> {
    let lower = target.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    Some(host_of(authority))
}

/// Validate and filter request headers, stripping non-WebSocket upgrades and
/// recording `Host`, `Content-Length`, and `Transfer-Encoding` values.
fn filter_headers<'a>(
    request_line: &str,
    lines: &[&'a str],
    hosts: &mut Vec<String>,
) -> Result<FilteredHeaders<'a>, Stop> {
    let (mut host_headers, mut lengths, mut encodings) = (0, vec![], vec![]);
    let mut websocket = false;
    let mut out = format!("{request_line}\r\n");
    for &line in lines {
        let (name, value) = line.split_once(':').ok_or(Stop::Invalid)?;
        if !is_token(name) {
            return Err(Stop::Invalid); // also folded lines and "Name :"
        }
        let value = value.trim_matches([' ', '\t']);
        match name.to_ascii_lowercase().as_str() {
            "host" => {
                host_headers += 1;
                hosts.push(host_of(value));
            }
            "content-length" => lengths.push(value),
            "transfer-encoding" => encodings.push(value),
            "upgrade" => {
                // Only WebSocket stays with the same site. Other upgrades
                // (h2c could carry requests for any site) are left out, so
                // the server answers in HTTP/1.1.
                if value.eq_ignore_ascii_case("websocket") {
                    websocket = true;
                } else {
                    continue;
                }
            }
            "http2-settings" => continue,
            _ => {}
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    if host_headers > 1 || hosts.is_empty() || hosts.iter().any(|h| h.is_empty()) {
        return Err(Stop::Invalid);
    }
    Ok(FilteredHeaders {
        bytes: out.into_bytes(),
        lengths,
        encodings,
        websocket,
    })
}

/// Resolve unambiguous body framing from `Transfer-Encoding` and `Content-Length`.
fn resolve_body_framing(encodings: &[&str], lengths: &[&str], version: &str) -> Result<Body, Stop> {
    match (encodings, lengths) {
        ([], []) => Ok(Body::Length(0)),
        ([], [first, rest @ ..]) => {
            if !first.bytes().all(|b| b.is_ascii_digit()) || rest.iter().any(|l| l != first) {
                return Err(Stop::Invalid);
            }
            Ok(Body::Length(first.parse().map_err(|_| Stop::Invalid)?))
        }
        ([te], []) if te.eq_ignore_ascii_case("chunked") && version == "HTTP/1.1" => {
            Ok(Body::Chunked)
        }
        _ => Err(Stop::Invalid),
    }
}

/// Parse and check a request head (ending in an empty line). Strict: every
/// line ends in CRLF, no folded or nameless headers, one Host, and a body
/// length nobody can read two ways.
fn parse_head(head: &[u8]) -> Result<Head, Stop> {
    let (request_line, header_lines) = split_head_lines(head)?;
    let req = parse_request_line(request_line)?;
    let mut hosts: Vec<String> = absolute_uri_host(req.target).into_iter().collect();
    let headers = filter_headers(request_line, &header_lines, &mut hosts)?;
    let body = resolve_body_framing(&headers.encodings, &headers.lengths, req.version)?;
    Ok(Head {
        bytes: headers.bytes,
        hosts,
        body,
        websocket: headers.websocket,
    })
}

/// Read one CRLF-terminated line bounded by `MAX_HTTP_LINE`, rejecting bare
/// CR, LF, or NUL bytes. Returns `Ok(None)` when more input is needed.
fn read_crlf_line(rest: &[u8]) -> Result<Option<(&[u8], usize)>, Stop> {
    let Some(end) = find(rest, b"\r\n") else {
        if rest.len() > MAX_HTTP_LINE {
            return Err(Stop::Invalid);
        }
        return Ok(None);
    };
    let line = &rest[..end];
    if line.len() > MAX_HTTP_LINE || line.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(Stop::Invalid);
    }
    Ok(Some((line, end + 2)))
}

fn parse_chunk_size(line: &[u8]) -> Option<u64> {
    let size = line.split(|b| *b == b';').next().unwrap_or_default();
    std::str::from_utf8(size)
        .ok()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
}

fn is_valid_trailer_line(line: &[u8]) -> bool {
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return false;
    };
    std::str::from_utf8(&line[..colon])
        .ok()
        .is_some_and(is_token)
}

impl HttpGate {
    /// Whether a request has gone through already.
    pub fn started(&self) -> bool {
        self.started
    }

    /// Waiting for the server's answer to a WebSocket upgrade.
    pub fn awaiting_upgrade(&self) -> bool {
        self.state == Gate::AwaitUpgrade
    }

    /// Take bytes from the client and append what may go on to the server
    /// to `out`. On an error, `out` still holds what came before it.
    pub fn feed(&mut self, input: &[u8], sites: &dyn Sites, out: &mut Vec<u8>) -> Result<(), Stop> {
        self.pending.extend_from_slice(input);
        self.run(sites, out)
    }

    /// The site names of the first request (a WebSocket can only come
    /// from that one).
    pub fn first_hosts(&self) -> &[String] {
        &self.first_hosts
    }

    /// The server answered the upgrade request: with `101 Switching
    /// Protocols` (`switched`) or anything else, in which case requests go
    /// on as before.
    pub fn upgrade_answered(
        &mut self,
        switched: bool,
        sites: &dyn Sites,
        out: &mut Vec<u8>,
    ) -> Result<(), Stop> {
        if self.state == Gate::AwaitUpgrade {
            self.state = if switched { Gate::Open } else { Gate::Head };
        }
        self.run(sites, out)
    }

    fn request_done(&mut self) {
        self.state = if self.upgrade {
            Gate::AwaitUpgrade
        } else {
            Gate::Head
        };
    }

    fn step_head(
        &mut self,
        rest: &[u8],
        sites: &dyn Sites,
        out: &mut Vec<u8>,
    ) -> Result<Step, Stop> {
        let Some(end) = find(rest, b"\r\n\r\n") else {
            if rest.len() > MAX_HTTP_HEAD {
                return Err(Stop::Invalid);
            }
            return Ok(Step::NeedMore);
        };
        let head = parse_head(&rest[..end + 4])?;
        if let Some(host) = head.hosts.iter().find(|h| sites.blocked(h)) {
            return Err(Stop::Blocked(host.clone()));
        }
        if !head.hosts.iter().all(|h| sites.reaches(h)) {
            return Err(Stop::Invalid);
        }
        // A switch of protocols is only followed on a fresh connection.
        if head.websocket && self.started {
            return Err(Stop::Invalid);
        }
        for h in &head.hosts {
            sites.observed(h);
        }
        out.extend_from_slice(&head.bytes);
        if !self.started {
            self.first_hosts = head.hosts;
        }
        self.started = true;
        self.upgrade = head.websocket;
        match head.body {
            Body::Length(0) => self.request_done(),
            Body::Length(n) => self.state = Gate::Body(n),
            Body::Chunked => self.state = Gate::ChunkSize,
        }
        Ok(Step::Consumed(end + 4))
    }

    fn step_body_bytes(&mut self, rest: &[u8], n: u64, out: &mut Vec<u8>) -> Step {
        let take = rest.len().min(usize::try_from(n).unwrap_or(usize::MAX));
        out.extend_from_slice(&rest[..take]);
        let left = n - take as u64;
        match (self.state, left) {
            (Gate::Body(_), 0) => self.request_done(),
            (Gate::Body(_), _) => self.state = Gate::Body(left),
            (_, 0) => self.state = Gate::ChunkEnd,
            _ => self.state = Gate::ChunkData(left),
        }
        Step::Consumed(take)
    }

    fn step_chunk_end(&mut self, rest: &[u8], out: &mut Vec<u8>) -> Result<Step, Stop> {
        if rest.len() < 2 {
            return Ok(Step::NeedMore);
        }
        if &rest[..2] != b"\r\n" {
            return Err(Stop::Invalid);
        }
        out.extend_from_slice(b"\r\n");
        self.state = Gate::ChunkSize;
        Ok(Step::Consumed(2))
    }

    fn step_chunk_size(&mut self, rest: &[u8], out: &mut Vec<u8>) -> Result<Step, Stop> {
        let Some((line, consumed)) = read_crlf_line(rest)? else {
            return Ok(Step::NeedMore);
        };
        let size = parse_chunk_size(line).ok_or(Stop::Invalid)?;
        self.state = if size == 0 {
            self.trailers = 0;
            Gate::Trailers
        } else {
            Gate::ChunkData(size)
        };
        out.extend_from_slice(&rest[..consumed]);
        Ok(Step::Consumed(consumed))
    }

    fn step_trailers(&mut self, rest: &[u8], out: &mut Vec<u8>) -> Result<Step, Stop> {
        let Some((line, consumed)) = read_crlf_line(rest)? else {
            return Ok(Step::NeedMore);
        };
        if line.is_empty() {
            self.request_done();
        } else {
            self.trailers += line.len();
            if self.trailers > MAX_HTTP_HEAD || !is_valid_trailer_line(line) {
                return Err(Stop::Invalid);
            }
        }
        out.extend_from_slice(&rest[..consumed]);
        Ok(Step::Consumed(consumed))
    }

    fn run(&mut self, sites: &dyn Sites, out: &mut Vec<u8>) -> Result<(), Stop> {
        let data = std::mem::take(&mut self.pending);
        let mut pos = 0;
        let result = loop {
            let rest = &data[pos..];
            if rest.is_empty() {
                break Ok(());
            }
            let step = match self.state {
                Gate::Open => {
                    out.extend_from_slice(rest);
                    Ok(Step::Consumed(rest.len()))
                }
                Gate::AwaitUpgrade => Ok(Step::NeedMore),
                Gate::Head => self.step_head(rest, sites, out),
                Gate::Body(n) | Gate::ChunkData(n) => Ok(self.step_body_bytes(rest, n, out)),
                Gate::ChunkEnd => self.step_chunk_end(rest, out),
                Gate::ChunkSize => self.step_chunk_size(rest, out),
                Gate::Trailers => self.step_trailers(rest, out),
            };
            match step {
                Ok(Step::Consumed(n)) => pos += n,
                Ok(Step::NeedMore) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        self.pending = data[pos..].to_vec();
        result
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn block_page(host: &str, meta: Option<&BlockMeta>, now: f64) -> String {
    let sanitized_host: String = host
        .trim_end_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    let host_display = if sanitized_host.is_empty() {
        "this site".to_string()
    } else {
        escape_html(&sanitized_host)
    };

    let details_html = match meta {
        Some(m) => {
            let block_name = escape_html(&m.block_name);
            let time_row = match m.unblock_at.filter(|&until| until > now) {
                Some(until) => {
                    let remaining = escape_html(&format_duration(until - now));
                    let at = format_time(until);
                    let time_text = if at.is_empty() {
                        format!("in {remaining}")
                    } else {
                        format!("in {remaining} (at {})", escape_html(&at))
                    };
                    format!(
                        "<div class=row><dt class=label>Unblocks</dt><dd class=val>{time_text}</dd></div>"
                    )
                }
                None => String::new(),
            };
            let break_html = if m.break_available {
                "<p class=hint>Need a short pause? A break is available in DeepWork.</p>"
            } else {
                ""
            };
            format!(
                "<dl class=card><div class=row><dt class=label>Active block</dt><dd class=val>{block_name}</dd></div>{time_row}</dl>{break_html}"
            )
        }
        None => String::new(),
    };

    let quote_html = match meta
        .and_then(|m| m.message.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(msg) => escape_html(msg),
        None => "Stay focused &mdash; it&rsquo;ll still be there when your block ends.".to_string(),
    };

    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <title>Blocked &mdash; DeepWork</title><style>\
         :root{{color-scheme:light dark}}\
         body{{font:16px/1.5 system-ui,-apple-system,sans-serif;display:grid;place-items:center;\
         min-height:92vh;margin:0;padding:1.5em;box-sizing:border-box;background:#f6f5f4;color:#2e3436}}\
         main{{text-align:center;max-width:30em;width:100%}}\
         .icon{{font-size:3em;line-height:1;margin-bottom:.25em}}\
         h1{{font-size:1.75em;margin:.2em 0 .4em;letter-spacing:-.01em}}\
         .host{{display:inline-block;padding:.2em .65em;border-radius:999px;background:rgba(0,0,0,.06);\
         font-weight:600;word-break:break-all;margin:.25em 0 1em}}\
         .card{{background:#fff;border:1px solid rgba(0,0,0,.08);border-radius:12px;padding:.75em 1.1em;\
         margin:.5em 0 1.25em;text-align:left;box-shadow:0 1px 3px rgba(0,0,0,.05)}}\
         .row{{display:flex;justify-content:space-between;gap:1em;padding:.35em 0}}\
         .row+.row{{border-top:1px solid rgba(0,0,0,.07)}}\
         dd{{margin:0}}\
         .label{{opacity:.72;font-size:.92em}}\
         .val{{font-weight:600;text-align:right;word-break:break-word}}\
         .quote{{opacity:.8;margin:.75em 0 0}}\
         .hint{{margin:1em 0 0;padding:.65em .9em;border-radius:10px;background:rgba(53,132,228,.12);\
         color:#1a5fb4;font-size:.93em;font-weight:500}}\
         @media(prefers-color-scheme:dark){{\
         body{{background:#222226;color:#eee}}\
         .host{{background:rgba(255,255,255,.09)}}\
         .card{{background:#2e2e33;border-color:rgba(255,255,255,.1)}}\
         .row+.row{{border-top-color:rgba(255,255,255,.08)}}\
         .hint{{background:rgba(98,160,234,.16);color:#99c1f1}}}}\
         </style></head><body><main><div class=icon aria-hidden=\"true\">&#x1F6E1;</div><h1>Blocked by DeepWork</h1>\
         <div class=host>{host_display}</div>{details_html}\
         <p class=quote>{quote_html}</p>\
         </main></body></html>"
    );
    format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
         Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Build the plain-HTTP response for a blocked request: an `HTTP/1.1 302 Found`
/// redirect when a safe `http://` or `https://` redirect URL is configured and
/// its target host is not currently blocked by `rules`, otherwise the 403 HTML
/// [`block_page`].
pub fn block_response(host: &str, meta: Option<&BlockMeta>, rules: &WebRules, now: f64) -> String {
    if let Some(raw_url) = meta.and_then(|m| m.redirect_url.as_deref()) {
        // Strip CR/LF defensively before validation to prevent header injection.
        let cleaned: String = raw_url
            .chars()
            .filter(|&c| c != '\r' && c != '\n')
            .collect();
        if let Ok(safe_url) = validate_redirect_url(&cleaned)
            && !safe_url.is_empty()
            && let Some(target_host) = redirect_url_host(&safe_url)
            && !rules.is_blocked(&target_host)
        {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: {safe_url}\r\nCache-Control: no-store\r\n\
                 Connection: close\r\nContent-Length: 0\r\n\r\n"
            );
        }
    }
    block_page(host, meta, now)
}

#[cfg(test)]
pub(crate) mod tests;
