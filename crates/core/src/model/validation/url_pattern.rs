//! Validation and normalization for extension-enforced URL patterns (regexes
//! and host-keyword wildcards).
//!
//! These rules are kept strictly isolated from `BlockConfig::websites` and
//! `BlockConfig::website_exceptions` so they are never written to `/etc/hosts`,
//! Linux SNI `WebRules`, Chromium `URLBlocklist`, or Firefox `WebsiteFilter`.

use super::super::block::MAX_URL_PATTERN_LEN;
use super::{ValidationError, invalid};

const MAX_REGEX_NESTING_DEPTH: usize = 16;
const MAX_REGEX_REPEAT_BOUND: u32 = 64;

/// Returns `true` if `rule` is a slash-delimited regex pattern (`/pattern/`).
pub fn is_regex_url_pattern(rule: &str) -> bool {
    rule.len() >= 2 && rule.starts_with('/') && rule.ends_with('/')
}

/// Validate a raw regex body (without surrounding `/.../`) and normalize it to
/// `/pattern/`. Used for LeechBlock `regexpBlock` / `regexpAllow` values.
pub fn normalize_regex_pattern(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return invalid("URL regex pattern cannot be empty");
    }
    let body = if is_regex_url_pattern(trimmed) {
        &trimmed[1..trimmed.len() - 1]
    } else if let Some(rest) = trimmed.strip_prefix('~') {
        rest
    } else {
        trimmed
    };
    validate_linear_regex(body, trimmed)?;
    let normalized = format!("/{body}/");
    if normalized.len() > MAX_URL_PATTERN_LEN {
        return invalid(format!(
            "“{trimmed}” is too long (maximum {MAX_URL_PATTERN_LEN} characters)"
        ));
    }
    Ok(normalized)
}

/// Normalize and validate an extension-enforced URL pattern rule.
///
/// Accepts:
/// - Slash-delimited or tilde-prefixed regexes (`/shorts|reels/`, `~^https?://.*video`),
///   normalized to `/pattern/` and checked for RE2-compatible syntax and ReDoS safety.
/// - Host-level or cross-domain keyword wildcards (`*gambling*`, `*news*.com`,
///   `*.example.*/watch*`), normalized to lowercase host/keyword with collapsed `*`.
pub fn normalize_url_pattern_rule(raw: &str) -> Result<String, ValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return invalid("URL pattern cannot be empty");
    }
    if trimmed.len() > MAX_URL_PATTERN_LEN {
        return invalid(format!(
            "“{trimmed}” is too long (maximum {MAX_URL_PATTERN_LEN} characters)"
        ));
    }
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return invalid(format!("“{trimmed}” contains invalid control characters"));
    }

    if is_regex_url_pattern(trimmed) || trimmed.starts_with('~') {
        return normalize_regex_pattern(trimmed);
    }

    normalize_wildcard_url_pattern(trimmed)
}

fn normalize_wildcard_url_pattern(trimmed: &str) -> Result<String, ValidationError> {
    if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return invalid(format!("“{trimmed}” is not a valid URL pattern"));
    }
    if trimmed.contains('#') {
        return invalid(format!(
            "“{trimmed}” contains a URL fragment (#...), which browsers cannot filter; remove the # fragment"
        ));
    }
    if !trimmed.contains('*') {
        return invalid(format!(
            "“{trimmed}” must include a * wildcard (e.g. *gambling*) or use /regex/ syntax"
        ));
    }
    if trimmed.bytes().any(|b| {
        matches!(
            b,
            b'[' | b']' | b'{' | b'}' | b'\\' | b'^' | b'|' | b'<' | b'>' | b'"' | b'`'
        )
    }) {
        return invalid(format!(
            "“{trimmed}” contains regex characters; wrap regex patterns in /.../ (e.g. /{trimmed}/)"
        ));
    }

    let s = strip_optional_scheme(trimmed)?;
    let (host_part, rest_part) = match s.find(['/', '?']) {
        Some(i) => (&s[..i], Some(&s[i..])),
        None => (s, None),
    };

    let norm_host = collapse_stars(&host_part.to_ascii_lowercase());
    let normalized = match rest_part {
        Some(rest) => {
            let norm_rest = collapse_stars(rest);
            if norm_rest == "/" || norm_rest == "/*" {
                norm_host
            } else {
                format!("{norm_host}{norm_rest}")
            }
        }
        None => norm_host,
    };

    if !normalized.chars().any(|c| c.is_ascii_alphanumeric()) {
        return invalid(format!(
            "“{trimmed}” is too broad; include at least one letter or digit in the wildcard pattern"
        ));
    }
    if normalized.len() > MAX_URL_PATTERN_LEN {
        return invalid(format!(
            "“{trimmed}” is too long (maximum {MAX_URL_PATTERN_LEN} characters)"
        ));
    }
    Ok(normalized)
}

fn strip_optional_scheme(trimmed: &str) -> Result<&str, ValidationError> {
    let Some(i) = trimmed.find("://") else {
        return Ok(trimmed);
    };
    let scheme = &trimmed[..i];
    if scheme.contains(['/', '?', '#']) {
        return Ok(trimmed);
    }
    if !(scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme == "*")
    {
        return invalid(format!(
            "“{trimmed}” uses an unsupported URL scheme; use http://, https://, or omit the scheme"
        ));
    }
    Ok(&trimmed[i + 3..])
}

fn collapse_stars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '*' && out.ends_with('*') {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Linear-time RE2-subset syntax validator and ReDoS guard.
///
/// Validates regex syntax in a single O(n) pass and rejects:
/// - Empty regexes or control characters.
/// - Non-linear-time features (backreferences `\1`-`\9`, lookarounds `(?=`, `(?!`, `(?<=`, `(?<!`).
/// - Catastrophic backtracking patterns (nested quantifiers where a quantified group
///   contains a quantified subexpression, or excessive repetition bounds / nesting depth).
fn validate_linear_regex(body: &str, original: &str) -> Result<(), ValidationError> {
    if body.is_empty() {
        return invalid(format!("“{original}” is an empty regex pattern"));
    }
    if body.len() + 2 > MAX_URL_PATTERN_LEN {
        return invalid(format!(
            "“{original}” is too long (maximum {MAX_URL_PATTERN_LEN} characters)"
        ));
    }
    if body.bytes().any(|b| b.is_ascii_control()) {
        return invalid(format!("“{original}” contains invalid control characters"));
    }

    let mut parser = RegexValidator {
        bytes: body.as_bytes(),
        pos: 0,
        depth: 0,
        original,
    };
    let _ = parser.parse_alternation()?;
    if parser.pos < parser.bytes.len() {
        return invalid(format!("“{original}” has an unmatched closing parenthesis"));
    }
    Ok(())
}

struct RegexValidator<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    original: &'a str,
}

#[derive(Clone, Copy)]
struct ExprInfo {
    /// Whether this expression contains any repetition quantifier (`*`, `+`, `{m,n}` with `n > 1`).
    has_quantifier: bool,
    /// Whether this expression contains a `|` alternation branch.
    has_alternation: bool,
    /// Whether this expression can match an empty string (used to reject `()*` / `()+`).
    nullable: bool,
}

impl<'a> RegexValidator<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn err<T>(&self, detail: &str) -> Result<T, ValidationError> {
        invalid(format!(
            "“{}” is not a valid regex: {detail}",
            self.original
        ))
    }

    fn parse_alternation(&mut self) -> Result<ExprInfo, ValidationError> {
        let mut info = self.parse_concat()?;
        while self.peek() == Some(b'|') {
            self.pos += 1;
            let rhs = self.parse_concat()?;
            info.has_quantifier |= rhs.has_quantifier;
            info.has_alternation = true;
            info.nullable |= rhs.nullable;
        }
        Ok(info)
    }

    fn parse_concat(&mut self) -> Result<ExprInfo, ValidationError> {
        let mut has_quantifier = false;
        let mut has_alternation = false;
        let mut nullable = true;
        let mut saw_atom = false;

        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            let atom = self.parse_quantified_atom()?;
            saw_atom = true;
            has_quantifier |= atom.has_quantifier;
            has_alternation |= atom.has_alternation;
            nullable &= atom.nullable;
        }

        if !saw_atom {
            return Ok(ExprInfo {
                has_quantifier: false,
                has_alternation: false,
                nullable: true,
            });
        }
        Ok(ExprInfo {
            has_quantifier,
            has_alternation,
            nullable,
        })
    }

    fn parse_quantified_atom(&mut self) -> Result<ExprInfo, ValidationError> {
        let (atom, quantifiable) = self.parse_atom()?;
        let Some(q) = self.parse_quantifier()? else {
            return Ok(atom);
        };
        if !quantifiable {
            return self.err("quantifier cannot follow an anchor or empty expression");
        }
        // Reject nested quantifiers (star-height > 1), quantified alternation groups
        // (e.g. `(a|aa)+`), and quantified nullable atoms to prevent catastrophic
        // backtracking in JavaScript RegExp fallback.
        if q.can_repeat_many && (atom.has_quantifier || atom.has_alternation || atom.nullable) {
            return self.err("nested or ambiguous quantifiers are not allowed (potential ReDoS)");
        }
        // Reject stacked quantifiers like `a++` or `a**` (lazy `?` is already consumed).
        if matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) {
            return self.err("multiple consecutive quantifiers are not allowed");
        }
        Ok(ExprInfo {
            has_quantifier: atom.has_quantifier || q.can_repeat_many,
            has_alternation: atom.has_alternation,
            nullable: q.min == 0 || atom.nullable,
        })
    }

    fn parse_atom(&mut self) -> Result<(ExprInfo, bool), ValidationError> {
        let b = self
            .peek()
            .ok_or_else(|| ValidationError(format!("“{}” ended unexpectedly", self.original)))?;
        match b {
            b'*' | b'+' | b'?' | b'{' => self.err("quantifier has nothing to repeat"),
            b'^' | b'$' => {
                self.pos += 1;
                Ok((
                    ExprInfo {
                        has_quantifier: false,
                        has_alternation: false,
                        nullable: true,
                    },
                    false,
                ))
            }
            b'(' => self.parse_group(),
            b'[' => {
                self.parse_char_class()?;
                Ok((
                    ExprInfo {
                        has_quantifier: false,
                        has_alternation: false,
                        nullable: false,
                    },
                    true,
                ))
            }
            b'\\' => self.parse_escape(),
            b'.' => {
                self.pos += 1;
                Ok((
                    ExprInfo {
                        has_quantifier: false,
                        has_alternation: false,
                        nullable: false,
                    },
                    true,
                ))
            }
            _ => {
                self.advance_utf8_char()?;
                Ok((
                    ExprInfo {
                        has_quantifier: false,
                        has_alternation: false,
                        nullable: false,
                    },
                    true,
                ))
            }
        }
    }

    fn parse_group(&mut self) -> Result<(ExprInfo, bool), ValidationError> {
        self.pos += 1; // consume '('
        self.depth += 1;
        if self.depth > MAX_REGEX_NESTING_DEPTH {
            return self.err("group nesting is too deep");
        }
        if self.peek() == Some(b'?') {
            self.pos += 1;
            match self.peek() {
                Some(b':') => {
                    self.pos += 1; // non-capturing group (?:...)
                }
                Some(b'=' | b'!' | b'<') => {
                    return self.err(
                        "lookarounds and named groups are not supported by linear-time regex filters",
                    );
                }
                _ => {
                    return self.err("unsupported group modifier");
                }
            }
        }
        let info = self.parse_alternation()?;
        if self.peek() != Some(b')') {
            return self.err("unclosed parenthesis");
        }
        self.pos += 1; // consume ')'
        self.depth -= 1;
        Ok((info, true))
    }

    fn parse_char_class(&mut self) -> Result<(), ValidationError> {
        self.pos += 1; // consume '['
        if self.peek() == Some(b'^') {
            self.pos += 1;
        }
        let mut count = 0usize;
        while let Some(b) = self.peek() {
            if b == b']' && count > 0 {
                self.pos += 1;
                return Ok(());
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return self.err("dangling backslash in character class");
                };
                if esc.is_ascii_digit() && esc != b'0' {
                    return self.err("backreferences are not supported");
                }
                self.advance_utf8_char()?;
            } else {
                self.advance_utf8_char()?;
            }
            count += 1;
        }
        self.err("unclosed character class")
    }

    fn parse_escape(&mut self) -> Result<(ExprInfo, bool), ValidationError> {
        self.pos += 1; // consume '\'
        let Some(esc) = self.peek() else {
            return self.err("dangling backslash at end of pattern");
        };
        if esc.is_ascii_digit() {
            return self.err("backreferences are not supported by linear-time regex filters");
        }
        if esc == b'k' {
            return self.err("named backreferences are not supported");
        }
        if matches!(esc, b'b' | b'B') {
            self.pos += 1;
            return Ok((
                ExprInfo {
                    has_quantifier: false,
                    has_alternation: false,
                    nullable: true,
                },
                false,
            ));
        }
        self.advance_utf8_char()?;
        Ok((
            ExprInfo {
                has_quantifier: false,
                has_alternation: false,
                nullable: false,
            },
            true,
        ))
    }

    fn parse_quantifier(&mut self) -> Result<Option<Quantifier>, ValidationError> {
        let q = match self.peek() {
            Some(b'*') => {
                self.pos += 1;
                Quantifier {
                    min: 0,
                    can_repeat_many: true,
                }
            }
            Some(b'+') => {
                self.pos += 1;
                Quantifier {
                    min: 1,
                    can_repeat_many: true,
                }
            }
            Some(b'?') => {
                self.pos += 1;
                Quantifier {
                    min: 0,
                    can_repeat_many: false,
                }
            }
            Some(b'{') => self.parse_braced_quantifier()?,
            _ => return Ok(None),
        };
        // Optional lazy modifier (`*?`, `+?`, `??`, `{m,n}?`).
        if self.peek() == Some(b'?') {
            self.pos += 1;
        }
        Ok(Some(q))
    }

    fn parse_braced_quantifier(&mut self) -> Result<Quantifier, ValidationError> {
        self.pos += 1; // consume '{'
        let min = self.parse_uint()?;
        if min > MAX_REGEX_REPEAT_BOUND {
            return self.err("repetition bound is too large");
        }
        let max = match self.peek() {
            Some(b'}') => {
                self.pos += 1;
                Some(min)
            }
            Some(b',') => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    None
                } else {
                    let upper = self.parse_uint()?;
                    if upper > MAX_REGEX_REPEAT_BOUND {
                        return self.err("repetition bound is too large");
                    }
                    if upper < min {
                        return self.err("repetition upper bound is less than lower bound");
                    }
                    if self.peek() != Some(b'}') {
                        return self.err("unclosed repetition quantifier");
                    }
                    self.pos += 1;
                    Some(upper)
                }
            }
            _ => return self.err("invalid repetition quantifier"),
        };
        Ok(Quantifier {
            min,
            can_repeat_many: max.is_none_or(|m| m > 1),
        })
    }

    fn parse_uint(&mut self) -> Result<u32, ValidationError> {
        let start = self.pos;
        let mut val: u32 = 0;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            val = val.saturating_mul(10).saturating_add(u32::from(b - b'0'));
            self.pos += 1;
        }
        if self.pos == start {
            return self.err("expected digit in repetition quantifier");
        }
        Ok(val)
    }

    fn advance_utf8_char(&mut self) -> Result<(), ValidationError> {
        let rest = std::str::from_utf8(&self.bytes[self.pos..])
            .map_err(|_| ValidationError(format!("“{}” is not valid UTF-8", self.original)))?;
        let Some(ch) = rest.chars().next() else {
            return self.err("unexpected end of pattern");
        };
        self.pos += ch.len_utf8();
        Ok(())
    }
}

struct Quantifier {
    min: u32,
    can_repeat_many: bool,
}
