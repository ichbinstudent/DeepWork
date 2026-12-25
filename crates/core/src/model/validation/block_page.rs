use std::collections::HashSet;

use super::super::block::{MAX_BLOCK_MESSAGE_CHARS, MAX_REDIRECT_URL_CHARS};
use super::super::settings::MAX_BLOCK_QUOTES;
use super::{ValidationError, invalid};

/// Trims a text for the block page and checks that it fits on it.
fn validate_text(raw: &str, one: &str, all: &str) -> Result<String, ValidationError> {
    let text = raw.trim();
    if text.chars().any(char::is_control) {
        return invalid(format!("{all} cannot contain control characters"));
    }
    if text.chars().count() > MAX_BLOCK_MESSAGE_CHARS {
        return invalid(format!(
            "{one} can be at most {MAX_BLOCK_MESSAGE_CHARS} characters"
        ));
    }
    Ok(text.to_string())
}

/// Validate and normalize a custom block message, which may be empty.
pub fn validate_block_message(raw: &str) -> Result<String, ValidationError> {
    validate_text(raw, "Block message", "Block message")
}

/// Validate and normalize a single motivational quote.
pub fn validate_single_quote(raw: &str) -> Result<String, ValidationError> {
    if raw.trim().is_empty() {
        return invalid("Enter a quote");
    }
    validate_text(raw, "Each quote", "Quotes")
}

/// Validate motivational quotes, without empty and repeated ones.
pub fn validate_block_quotes(quotes: &[String]) -> Result<Vec<String>, ValidationError> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in quotes.iter().filter(|raw| !raw.trim().is_empty()) {
        let quote = validate_single_quote(raw)?;
        if seen.insert(quote.clone()) {
            out.push(quote);
        }
    }
    if out.len() > MAX_BLOCK_QUOTES {
        return invalid(format!("You can add at most {MAX_BLOCK_QUOTES} quotes"));
    }
    Ok(out)
}

/// The lowercase host of the part of a URL between `//` and the path.
fn host(authority: &str) -> Option<String> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (address, port) = rest.split_once(']')?;
        let is_part = |c: char| c.is_ascii_hexdigit() || c == ':' || c == '.';
        if address.is_empty() || !address.chars().all(is_part) {
            return None;
        }
        let port = (!port.is_empty()).then(|| port.strip_prefix(':').unwrap_or_default());
        (address, port)
    } else {
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let host = host.trim_end_matches('.');
        let is_label = |label: &str| {
            let mut chars = label.chars();
            chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !(label.is_empty() || label.starts_with('-') || label.ends_with('-'))
        };
        if !host.split('.').all(is_label) {
            return None;
        }
        (host, port)
    };
    let port_ok = port.is_none_or(|port| port.parse::<u16>().is_ok_and(|port| port > 0));
    port_ok.then(|| host.to_ascii_lowercase())
}

/// Validate and normalize the address of a page to show instead of a blocked
/// one, or an empty text.
pub fn validate_redirect_url(raw: &str) -> Result<String, ValidationError> {
    let url = raw.trim();
    if url.is_empty() {
        return Ok(String::new());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return invalid("Redirect URL cannot contain spaces or control characters");
    }
    if url.chars().count() > MAX_REDIRECT_URL_CHARS {
        return invalid(format!(
            "Redirect URL can be at most {MAX_REDIRECT_URL_CHARS} characters"
        ));
    }
    let (scheme, rest) = url.split_once("://").unwrap_or_default();
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return invalid("Redirect URL must start with http:// or https://");
    }
    if rest.split(['/', '?', '#']).next().and_then(host).is_none() {
        return invalid("Enter a valid http:// or https:// redirect URL");
    }
    Ok(format!("{scheme}://{rest}"))
}

/// The lowercase host of a valid `http://` or `https://` address.
pub fn redirect_url_host(url: &str) -> Option<String> {
    let url = validate_redirect_url(url).ok()?;
    host(url.split_once("://")?.1.split(['/', '?', '#']).next()?)
}
