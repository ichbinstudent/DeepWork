//! URL patterns, which the browser extension enforces: regular expressions and
//! wildcards that may be anywhere in an address.
//!
//! They are kept apart from the website rules of a block, because the hosts
//! file, the web filter and browser policies can't have them.

use super::super::block::MAX_URL_PATTERN_LEN;
use super::{ValidationError, collapse_stars, has_pattern_syntax, invalid, strip_web_scheme};

/// Whether `rule` is a regular expression: `/pattern/`.
pub fn is_regex_url_pattern(rule: &str) -> bool {
    rule.len() >= 2 && rule.starts_with('/') && rule.ends_with('/')
}

/// Checks a regular expression, which may be written as `/pattern/`,
/// `~pattern` or, in LeechBlock's files, just `pattern`.
pub fn normalize_regex_pattern(raw: &str) -> Result<String, ValidationError> {
    let rule = raw.trim();
    let body = if is_regex_url_pattern(rule) {
        &rule[1..rule.len() - 1]
    } else {
        rule.strip_prefix('~').unwrap_or(rule)
    };
    if body.is_empty() {
        return invalid(format!("“{rule}” is an empty regex pattern"));
    }
    check_length_and_characters(rule, body.len() + 2)?;
    let mut regex = Regex {
        rest: body.chars(),
        depth: 0,
    };
    let checked = regex.alternatives().and_then(|_| match regex.peek() {
        Some(_) => Err("unmatched closing parenthesis"),
        None => Ok(()),
    });
    match checked {
        Ok(()) => Ok(format!("/{body}/")),
        Err(reason) => invalid(format!("“{rule}” is not a valid regex: {reason}")),
    }
}

/// Checks a URL pattern: a regular expression as `/shorts|reels/` or
/// `~^https?://.*video`, or a wildcard such as `*gambling*` and
/// `*.example.*/watch*`.
pub fn normalize_url_pattern_rule(raw: &str) -> Result<String, ValidationError> {
    let rule = raw.trim();
    if rule.is_empty() {
        return invalid("URL pattern cannot be empty");
    }
    check_length_and_characters(rule, rule.len())?;
    if is_regex_url_pattern(rule) || rule.starts_with('~') {
        return normalize_regex_pattern(rule);
    }
    let problem = if rule.contains(|c: char| c.is_ascii_whitespace()) {
        "is not a valid URL pattern"
    } else if rule.contains('#') {
        "contains a URL fragment (#...), which browsers cannot filter; remove the # fragment"
    } else if !rule.contains('*') {
        "must include a * wildcard (e.g. *gambling*) or use /regex/ syntax"
    } else if has_pattern_syntax(rule) {
        "contains regex characters; wrap regex patterns in /.../"
    } else {
        let url = strip_web_scheme(rule)?;
        let (host, path) = url.split_at(url.find(['/', '?']).unwrap_or(url.len()));
        let path = collapse_stars(path);
        let path = if path == "/" || path == "/*" {
            ""
        } else {
            &path
        };
        let pattern = collapse_stars(&host.to_ascii_lowercase()) + path;
        if pattern.contains(|c: char| c.is_ascii_alphanumeric()) {
            return Ok(pattern);
        }
        "is too broad; include at least one letter or digit in the wildcard pattern"
    };
    invalid(format!("“{rule}” {problem}"))
}

fn check_length_and_characters(rule: &str, len: usize) -> Result<(), ValidationError> {
    if len > MAX_URL_PATTERN_LEN {
        return invalid(format!(
            "“{rule}” is too long (maximum {MAX_URL_PATTERN_LEN} characters)"
        ));
    }
    if rule.contains(|c: char| c.is_ascii_control()) {
        return invalid(format!("“{rule}” contains invalid control characters"));
    }
    Ok(())
}

/// Checks the syntax of a regular expression in one pass. Refused is also what
/// RE2 doesn't have (backreferences, lookarounds), and what could take a
/// browser forever: repeating something that itself repeats, has alternatives
/// or can be empty.
struct Regex<'a> {
    rest: std::str::Chars<'a>,
    depth: usize,
}

const MAX_DEPTH: usize = 16;
const MAX_REPEAT: u32 = 64;

type Checked<T> = Result<T, &'static str>;

#[derive(Clone, Copy)]
struct Part {
    /// Repeats or has alternatives.
    ambiguous: bool,
    can_be_empty: bool,
}

impl Regex<'_> {
    fn peek(&self) -> Option<char> {
        self.rest.clone().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let there = self.peek() == Some(c);
        if there {
            self.rest.next();
        }
        there
    }

    fn alternatives(&mut self) -> Checked<Part> {
        let mut all = self.sequence()?;
        while self.eat('|') {
            all.can_be_empty |= self.sequence()?.can_be_empty;
            all.ambiguous = true;
        }
        Ok(all)
    }

    fn sequence(&mut self) -> Checked<Part> {
        let mut all = Part {
            ambiguous: false,
            can_be_empty: true,
        };
        while self.peek().is_some_and(|c| c != '|' && c != ')') {
            let next = self.repeated()?;
            all.ambiguous |= next.ambiguous;
            all.can_be_empty &= next.can_be_empty;
        }
        Ok(all)
    }

    fn repeated(&mut self) -> Checked<Part> {
        let (part, repeatable) = self.part()?;
        let Some((min, many)) = self.quantifier()? else {
            return Ok(part);
        };
        if !repeatable {
            return Err("quantifier cannot follow an anchor or empty expression");
        }
        if many && (part.ambiguous || part.can_be_empty) {
            return Err("nested or ambiguous quantifiers are not allowed (potential ReDoS)");
        }
        if self.peek().is_some_and(|c| "*+?{".contains(c)) {
            return Err("multiple consecutive quantifiers are not allowed");
        }
        Ok(Part {
            ambiguous: part.ambiguous || many,
            can_be_empty: part.can_be_empty || min == 0,
        })
    }

    /// A character, class or group, and whether it can be repeated.
    fn part(&mut self) -> Checked<(Part, bool)> {
        let anchor = (
            Part {
                ambiguous: false,
                can_be_empty: true,
            },
            false,
        );
        let character = (
            Part {
                ambiguous: false,
                can_be_empty: false,
            },
            true,
        );
        match self.rest.next().unwrap_or_default() {
            '*' | '+' | '?' | '{' => Err("quantifier has nothing to repeat"),
            '^' | '$' => Ok(anchor),
            '(' => Ok((self.group()?, true)),
            '[' => self.class().map(|()| character),
            '\\' => match self.rest.next() {
                None => Err("dangling backslash at end of pattern"),
                Some('0'..='9' | 'k') => {
                    Err("backreferences are not supported by linear-time regex filters")
                }
                Some('b' | 'B') => Ok(anchor),
                Some(_) => Ok(character),
            },
            _ => Ok(character),
        }
    }

    fn group(&mut self) -> Checked<Part> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("group nesting is too deep");
        }
        if self.eat('?') && !self.eat(':') {
            return Err(
                "lookarounds and named groups are not supported by linear-time regex filters",
            );
        }
        let inner = self.alternatives()?;
        self.depth -= 1;
        if self.eat(')') {
            Ok(inner)
        } else {
            Err("unclosed parenthesis")
        }
    }

    /// The rest of a class such as `[a-z]`. A `]` at its start is one of the
    /// characters.
    fn class(&mut self) -> Checked<()> {
        self.eat('^');
        let mut first = true;
        while let Some(c) = self.rest.next() {
            match c {
                ']' if !first => return Ok(()),
                '\\' if matches!(self.rest.next(), Some('1'..='9')) => {
                    return Err("backreferences are not supported");
                }
                _ => first = false,
            }
        }
        Err("unclosed character class")
    }

    /// How often the last part has to be there at least, and whether it may be
    /// there more than once.
    fn quantifier(&mut self) -> Checked<Option<(u32, bool)>> {
        let found = match self.peek() {
            Some('*') => (0, true),
            Some('+') => (1, true),
            Some('?') => (0, false),
            Some('{') => self.bounds()?,
            _ => return Ok(None),
        };
        self.rest.next();
        // It may be lazy.
        self.eat('?');
        Ok(Some(found))
    }

    /// Those of `{2}`, `{2,}` or `{2,5}`, up to the `}`.
    fn bounds(&mut self) -> Checked<(u32, bool)> {
        self.rest.next();
        let min = self.number()?;
        let max = match (self.eat(','), self.peek()) {
            (false, _) => min,
            (true, Some('}')) => u32::MAX,
            (true, _) => self.number()?,
        };
        if self.peek() != Some('}') {
            return Err("invalid or unclosed repetition quantifier");
        }
        if max < min {
            return Err("repetition upper bound is less than lower bound");
        }
        Ok((min, max > 1))
    }

    fn number(&mut self) -> Checked<u32> {
        let text = self.rest.as_str();
        let end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        if end == 0 {
            return Err("expected digit in repetition quantifier");
        }
        self.rest = text[end..].chars();
        let number = text[..end].parse().ok().filter(|n| *n <= MAX_REPEAT);
        number.ok_or("repetition bound is too large")
    }
}
