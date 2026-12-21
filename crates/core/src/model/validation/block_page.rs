use std::collections::HashSet;

use super::super::block::{MAX_BLOCK_MESSAGE_CHARS, MAX_REDIRECT_URL_CHARS};
use super::super::settings::MAX_BLOCK_QUOTES;
use super::{ValidationError, invalid};

/// Validate and normalize a custom block message.
///
/// Trims surrounding whitespace, rejects control characters, and enforces
/// [`MAX_BLOCK_MESSAGE_CHARS`]. An empty or whitespace-only string becomes `""`.
pub fn validate_block_message(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(char::is_control) {
        return invalid("Block message cannot contain control characters");
    }
    if trimmed.chars().count() > MAX_BLOCK_MESSAGE_CHARS {
        return invalid(format!(
            "Block message can be at most {MAX_BLOCK_MESSAGE_CHARS} characters"
        ));
    }
    Ok(trimmed.to_string())
}

/// Validate and normalize a list of motivational quotes.
///
/// Trims each quote, drops blank entries, rejects control characters, enforces
/// [`MAX_BLOCK_MESSAGE_CHARS`] per quote, deduplicates preserving order, and
/// caps the list at [`MAX_BLOCK_QUOTES`].
pub fn validate_block_quotes(quotes: &[String]) -> Result<Vec<String>, ValidationError> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in quotes {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().any(char::is_control) {
            return invalid("Quotes cannot contain control characters");
        }
        if trimmed.chars().count() > MAX_BLOCK_MESSAGE_CHARS {
            return invalid(format!(
                "Each quote can be at most {MAX_BLOCK_MESSAGE_CHARS} characters"
            ));
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    if out.len() > MAX_BLOCK_QUOTES {
        return invalid(format!("You can add at most {MAX_BLOCK_QUOTES} quotes"));
    }
    Ok(out)
}

/// Validate and normalize a single motivational quote entry.
pub fn validate_single_quote(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return invalid("Enter a quote");
    }
    if trimmed.chars().any(char::is_control) {
        return invalid("Quotes cannot contain control characters");
    }
    if trimmed.chars().count() > MAX_BLOCK_MESSAGE_CHARS {
        return invalid(format!(
            "Each quote can be at most {MAX_BLOCK_MESSAGE_CHARS} characters"
        ));
    }
    Ok(trimmed.to_string())
}

fn split_scheme(url: &str) -> Option<(&'static str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme.eq_ignore_ascii_case("http") {
        Some(("http", rest))
    } else if scheme.eq_ignore_ascii_case("https") {
        Some(("https", rest))
    } else {
        None
    }
}

fn parse_authority_host(authority: &str) -> Option<String> {
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let (addr, rest) = after_open.split_once(']')?;
        if addr.is_empty()
            || !addr
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return None;
        }
        if !rest.is_empty() {
            let port_str = rest.strip_prefix(':')?;
            let port: u16 = port_str.parse().ok()?;
            if port == 0 {
                return None;
            }
        }
        return Some(addr.to_ascii_lowercase());
    }
    let (host, port_opt) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port_str) = port_opt {
        let port: u16 = port_str.parse().ok()?;
        if port == 0 {
            return None;
        }
    }
    let host_clean = host.trim_end_matches('.');
    if host_clean.is_empty() || host_clean.contains(':') {
        return None;
    }
    if host_clean.starts_with('.') || host_clean.contains("..") {
        return None;
    }
    for label in host_clean.split('.') {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return None;
        }
    }
    Some(host_clean.to_ascii_lowercase())
}

/// Validate and normalize an HTTP/HTTPS redirect URL.
///
/// Accepts only `http://` or `https://` URLs with a valid host, rejects
/// whitespace and control characters, and enforces [`MAX_REDIRECT_URL_CHARS`].
/// An empty or whitespace-only string becomes `""`.
pub fn validate_redirect_url(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return invalid("Redirect URL cannot contain spaces or control characters");
    }
    if trimmed.chars().count() > MAX_REDIRECT_URL_CHARS {
        return invalid(format!(
            "Redirect URL can be at most {MAX_REDIRECT_URL_CHARS} characters"
        ));
    }
    let Some((scheme, rest)) = split_scheme(trimmed) else {
        return invalid("Redirect URL must start with http:// or https://");
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if parse_authority_host(authority).is_none() {
        return invalid("Enter a valid http:// or https:// redirect URL");
    }
    Ok(format!("{scheme}://{rest}"))
}

/// Extract the normalized lowercase host from a valid `http://` or `https://` URL.
pub fn redirect_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let (_, rest) = split_scheme(trimmed)?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    parse_authority_host(&rest[..authority_end])
}
