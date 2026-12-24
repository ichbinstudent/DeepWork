//! Third-party blocker import parsers (Cold Turkey Blocker and LeechBlock NG).

use std::collections::{BTreeMap, HashSet};
use std::hash::BuildHasherDefault;

use serde_json::Value;

use super::domain_list::{
    FastHasher, ImportedWebsiteRule, ParsedDomainList, classify_import_website_rule,
    normalize_import_website_rule, parse_domain_list_with_exceptions,
};
use crate::model::{
    AppMode, BlockConfig, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, MAX_APPS, MAX_BLOCK_NAME_CHARS,
    MAX_URL_PATTERNS, MAX_USAGE_LIMIT_PERIOD_MINUTES, MAX_WEBSITES, MAX_WINDOW_TITLES,
    MIN_USAGE_LIMIT_PERIOD_MINUTES, Settings, WebsiteMode, normalize_app_rule,
    normalize_regex_pattern, normalize_window_title,
};
use crate::protocol::{EXPORT_FORMAT_VERSION, ExportBlock, ExportBundle};

/// Supported third-party blocker export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompetitorFormat {
    ColdTurkey,
    LeechBlock,
}

impl CompetitorFormat {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ColdTurkey => "Cold Turkey Blocker",
            Self::LeechBlock => "LeechBlock NG",
        }
    }
}

/// Result of converting a third-party blocker export into a DeepWork [`ExportBundle`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompetitorImport {
    pub format: CompetitorFormat,
    pub bundle: ExportBundle,
    pub imported_domains: usize,
    pub imported_exceptions: usize,
    pub imported_url_patterns: usize,
    pub imported_url_pattern_exceptions: usize,
    pub imported_window_titles: usize,
    pub imported_apps: usize,
    pub imported_usage_limits: usize,
    pub skipped_rules: usize,
}

/// Deduplicating rule collector that enforces a per-block capacity limit and
/// tracks skipped entries.
struct CappedRuleSet {
    seen: HashSet<String, BuildHasherDefault<FastHasher>>,
    items: Vec<String>,
    max: usize,
    skipped: usize,
}

impl CappedRuleSet {
    fn new(max: usize) -> Self {
        Self {
            seen: HashSet::with_hasher(BuildHasherDefault::default()),
            items: Vec::new(),
            max,
            skipped: 0,
        }
    }

    fn insert_with_key(&mut self, value: String, key: String) {
        if !self.seen.insert(key) {
            return;
        }
        if self.items.len() < self.max {
            self.items.push(value);
        } else {
            self.skipped += 1;
        }
    }

    fn push_website(&mut self, raw: &str) {
        if let Some(rule) = normalize_import_website_rule(raw, false) {
            let key = rule.clone();
            self.insert_with_key(rule, key);
        } else {
            self.skipped += 1;
        }
    }

    fn push_raw_pattern(&mut self, normalized: String) {
        let key = normalized.clone();
        self.insert_with_key(normalized, key);
    }

    fn push_regex_pattern(&mut self, raw: &str) {
        if let Ok(pattern) = normalize_regex_pattern(raw) {
            self.push_raw_pattern(pattern);
        } else {
            self.skipped += 1;
        }
    }

    fn push_window_title(&mut self, raw: &str) {
        if let Ok(title) = normalize_window_title(raw) {
            let key = title.to_lowercase();
            self.insert_with_key(title, key);
        } else {
            self.skipped += 1;
        }
    }

    fn push_app(&mut self, raw: &str) {
        if let Ok(app) = normalize_app_rule(raw, AppMode::Block) {
            let key = app.to_lowercase();
            self.insert_with_key(app, key);
        } else {
            self.skipped += 1;
        }
    }

    fn into_parts(self) -> (Vec<String>, usize) {
        (self.items, self.skipped)
    }
}

#[derive(Default)]
struct ParsedCompetitorBlock {
    block: Option<ExportBlock>,
    domains: usize,
    exceptions: usize,
    url_patterns: usize,
    url_pattern_exceptions: usize,
    window_titles: usize,
    apps: usize,
    usage_limits: usize,
    skipped: usize,
}

#[derive(Default)]
struct ImportAccumulator {
    blocks: Vec<ExportBlock>,
    imported_domains: usize,
    imported_exceptions: usize,
    imported_url_patterns: usize,
    imported_url_pattern_exceptions: usize,
    imported_window_titles: usize,
    imported_apps: usize,
    imported_usage_limits: usize,
    skipped_rules: usize,
}

impl ImportAccumulator {
    fn push_block(&mut self, parsed: ParsedCompetitorBlock) {
        if let Some(b) = parsed.block {
            self.blocks.push(b);
        }
        self.imported_domains += parsed.domains;
        self.imported_exceptions += parsed.exceptions;
        self.imported_url_patterns += parsed.url_patterns;
        self.imported_url_pattern_exceptions += parsed.url_pattern_exceptions;
        self.imported_window_titles += parsed.window_titles;
        self.imported_apps += parsed.apps;
        self.imported_usage_limits += parsed.usage_limits;
        self.skipped_rules += parsed.skipped;
    }

    fn push_cold_turkey_block(&mut self, obj: &serde_json::Map<String, Value>, default_name: &str) {
        let parsed = parse_cold_turkey_block(obj, default_name);
        self.push_block(parsed);
    }

    fn into_import(
        self,
        format: CompetitorFormat,
        empty_label: &str,
    ) -> Result<CompetitorImport, String> {
        if self.blocks.is_empty() {
            return Err(if self.skipped_rules > 0 {
                format!(
                    "No supported rules found in {empty_label} export ({} unsupported rules skipped)",
                    self.skipped_rules
                )
            } else {
                format!("No supported rules found in {empty_label} export")
            });
        }

        Ok(CompetitorImport {
            format,
            bundle: ExportBundle {
                format_version: EXPORT_FORMAT_VERSION,
                exported_at: None,
                deepwork_version: None,
                blocks: self.blocks,
                custom_lists: Vec::new(),
                settings: Settings::default(),
                stats: None,
                sessions: None,
            },
            imported_domains: self.imported_domains,
            imported_exceptions: self.imported_exceptions,
            imported_url_patterns: self.imported_url_patterns,
            imported_url_pattern_exceptions: self.imported_url_pattern_exceptions,
            imported_window_titles: self.imported_window_titles,
            imported_apps: self.imported_apps,
            imported_usage_limits: self.imported_usage_limits,
            skipped_rules: self.skipped_rules,
        })
    }
}

fn sanitize_block_name(raw: Option<&str>, fallback: &str) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(MAX_BLOCK_NAME_CHARS).collect()
    }
}

fn is_non_empty_json_entry(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.trim().is_empty(),
        Value::Null => false,
        _ => true,
    }
}

fn count_unsupported_json_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> usize {
    let mut count = 0;
    for key in keys {
        let Some(val) = obj.get(*key) else { continue };
        count += match val {
            Value::Array(arr) => arr.iter().filter(|v| is_non_empty_json_entry(v)).count(),
            Value::Object(map) if !map.is_empty() => map.len(),
            Value::String(s) if !s.trim().is_empty() => 1,
            _ => 0,
        };
    }
    count
}

fn has_cold_turkey_block_fields(obj: &serde_json::Map<String, Value>) -> bool {
    [
        "web",
        "websites",
        "sites",
        "exceptions",
        "webExceptions",
        "allow",
        "win",
        "windows",
        "windowTitles",
        "apps",
        "applications",
        "exe",
    ]
    .iter()
    .any(|k| obj.get(*k).is_some_and(Value::is_array))
}

struct ColdTurkeyRuleCollectors {
    domains: CappedRuleSet,
    exceptions: CappedRuleSet,
    url_patterns: CappedRuleSet,
    url_pattern_exceptions: CappedRuleSet,
}

fn ingest_cold_turkey_item(
    item: &Value,
    exceptions_only: bool,
    is_whitelist: bool,
    collectors: &mut ColdTurkeyRuleCollectors,
    skipped: &mut usize,
) {
    let Some(raw) = item.as_str() else {
        if is_non_empty_json_entry(item) {
            *skipped += 1;
        }
        return;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let stripped = trimmed.strip_prefix("@@");
    if exceptions_only || stripped.is_some() {
        if is_whitelist {
            *skipped += 1;
            return;
        }
        let target = stripped.unwrap_or(trimmed);
        match classify_import_website_rule(target, false) {
            Some(ImportedWebsiteRule::Website(rule)) => {
                collectors.exceptions.push_raw_pattern(rule);
            }
            Some(ImportedWebsiteRule::UrlPattern(pattern)) => {
                collectors.url_pattern_exceptions.push_raw_pattern(pattern);
            }
            None => *skipped += 1,
        }
    } else if is_whitelist {
        collectors.domains.push_website(trimmed);
    } else {
        match classify_import_website_rule(trimmed, false) {
            Some(ImportedWebsiteRule::Website(rule)) => {
                collectors.domains.push_raw_pattern(rule);
            }
            Some(ImportedWebsiteRule::UrlPattern(pattern)) => {
                collectors.url_patterns.push_raw_pattern(pattern);
            }
            None => *skipped += 1,
        }
    }
}

fn ingest_cold_turkey_entries(
    obj: &serde_json::Map<String, Value>,
    keys: &[&str],
    exceptions_only: bool,
    is_whitelist: bool,
    collectors: &mut ColdTurkeyRuleCollectors,
    skipped: &mut usize,
) {
    for key in keys {
        let Some(arr) = obj.get(*key).and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            ingest_cold_turkey_item(item, exceptions_only, is_whitelist, collectors, skipped);
        }
    }
}

fn ingest_cold_turkey_string_rules(
    obj: &serde_json::Map<String, Value>,
    keys: &[&str],
    target: &mut CappedRuleSet,
    push: impl Fn(&mut CappedRuleSet, &str),
    skipped: &mut usize,
) {
    for key in keys {
        let Some(val) = obj.get(*key) else { continue };
        match val {
            Value::Array(arr) => {
                for item in arr {
                    match item {
                        Value::String(raw) => {
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() {
                                push(target, trimmed);
                            }
                        }
                        Value::Null => {}
                        _ => *skipped += 1,
                    }
                }
            }
            Value::String(raw) => {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    push(target, trimmed);
                }
            }
            Value::Object(map) if !map.is_empty() => *skipped += map.len(),
            _ => {}
        }
    }
}

fn parse_cold_turkey_block(
    obj: &serde_json::Map<String, Value>,
    default_name: &str,
) -> ParsedCompetitorBlock {
    let name = sanitize_block_name(
        obj.get("name")
            .or_else(|| obj.get("listName"))
            .and_then(Value::as_str),
        default_name,
    );
    let is_whitelist = obj
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("whitelist") || t.eq_ignore_ascii_case("allow"));
    let website_mode = if is_whitelist {
        WebsiteMode::Allow
    } else {
        WebsiteMode::Block
    };

    let mut collectors = ColdTurkeyRuleCollectors {
        domains: CappedRuleSet::new(MAX_WEBSITES),
        exceptions: CappedRuleSet::new(MAX_WEBSITES),
        url_patterns: CappedRuleSet::new(MAX_URL_PATTERNS),
        url_pattern_exceptions: CappedRuleSet::new(MAX_URL_PATTERNS),
    };
    let mut window_titles = CappedRuleSet::new(MAX_WINDOW_TITLES);
    let mut apps = CappedRuleSet::new(MAX_APPS);
    let mut skipped = 0usize;

    ingest_cold_turkey_entries(
        obj,
        &["web", "websites", "sites"],
        false,
        is_whitelist,
        &mut collectors,
        &mut skipped,
    );
    ingest_cold_turkey_entries(
        obj,
        &["exceptions", "webExceptions", "allow"],
        true,
        is_whitelist,
        &mut collectors,
        &mut skipped,
    );
    ingest_cold_turkey_string_rules(
        obj,
        &["win", "windows", "windowTitles"],
        &mut window_titles,
        CappedRuleSet::push_window_title,
        &mut skipped,
    );
    ingest_cold_turkey_string_rules(
        obj,
        &["apps", "applications", "exe"],
        &mut apps,
        CappedRuleSet::push_app,
        &mut skipped,
    );

    let (websites, domain_skipped) = collectors.domains.into_parts();
    let (website_exceptions, exception_skipped) = collectors.exceptions.into_parts();
    let (url_patterns, pattern_skipped) = collectors.url_patterns.into_parts();
    let (url_pattern_exceptions, pattern_ex_skipped) =
        collectors.url_pattern_exceptions.into_parts();
    let (window_titles, title_skipped) = window_titles.into_parts();
    let (apps, app_skipped) = apps.into_parts();
    skipped += domain_skipped
        + exception_skipped
        + pattern_skipped
        + pattern_ex_skipped
        + title_skipped
        + app_skipped;

    skipped += count_unsupported_json_field(
        obj,
        &["folders", "files", "schedule", "schedules", "timers"],
    );

    let domain_count = websites.len();
    let exception_count = website_exceptions.len();
    let url_pattern_count = url_patterns.len();
    let url_pattern_exception_count = url_pattern_exceptions.len();
    let window_title_count = window_titles.len();
    let app_count = apps.len();
    if domain_count == 0
        && exception_count == 0
        && url_pattern_count == 0
        && url_pattern_exception_count == 0
        && window_title_count == 0
        && app_count == 0
    {
        return ParsedCompetitorBlock {
            skipped,
            ..ParsedCompetitorBlock::default()
        };
    }

    let block = ExportBlock {
        id: None,
        config: BlockConfig {
            name,
            websites,
            website_mode,
            website_exceptions,
            url_patterns,
            url_pattern_exceptions,
            apps,
            window_titles,
            ..BlockConfig::default()
        },
        had_password: false,
    };
    ParsedCompetitorBlock {
        block: Some(block),
        domains: domain_count,
        exceptions: exception_count,
        url_patterns: url_pattern_count,
        url_pattern_exceptions: url_pattern_exception_count,
        window_titles: window_title_count,
        apps: app_count,
        usage_limits: 0,
        skipped,
    }
}

fn collect_cold_turkey_blocks(blocks_val: &Value, acc: &mut ImportAccumulator) -> bool {
    let mut matched_any = false;
    if let Some(map) = blocks_val.as_object() {
        for (name, v) in map {
            let Some(block_obj) = v.as_object().filter(|o| has_cold_turkey_block_fields(o)) else {
                continue;
            };
            matched_any = true;
            acc.push_cold_turkey_block(block_obj, name);
        }
        return matched_any;
    }
    let Some(arr) = blocks_val.as_array() else {
        return false;
    };
    for (idx, v) in arr.iter().enumerate() {
        let Some(block_obj) = v.as_object().filter(|o| has_cold_turkey_block_fields(o)) else {
            continue;
        };
        matched_any = true;
        let fallback = format!("Cold Turkey Block {}", idx + 1);
        acc.push_cold_turkey_block(block_obj, &fallback);
    }
    matched_any
}

pub(crate) const UNRECOGNIZED_IMPORT_FORMAT_MSG: &str = "Unrecognized file format: expected a DeepWork backup (.json), Cold Turkey blocklist (.ctb), or LeechBlock export (LeechBlockOptions.txt)";

/// Extract a Cold Turkey Blocker export from an already-parsed JSON object.
///
/// Returns `None` if the object is a native DeepWork backup (contains
/// `"format_version"`) or does not match Cold Turkey's block schema.
pub(crate) fn try_parse_cold_turkey_object(
    obj: &serde_json::Map<String, Value>,
) -> Option<Result<CompetitorImport, String>> {
    // Never misidentify a native DeepWork ExportBundle (even a malformed one) as Cold Turkey.
    if obj.contains_key("format_version") {
        return None;
    }

    let mut acc = ImportAccumulator::default();
    if has_cold_turkey_block_fields(obj) {
        acc.push_cold_turkey_block(obj, "Cold Turkey Block");
    } else if !collect_cold_turkey_blocks(obj.get("blocks")?, &mut acc) {
        return None;
    }

    Some(acc.into_import(CompetitorFormat::ColdTurkey, "Cold Turkey"))
}

fn try_parse_cold_turkey(bytes: &[u8]) -> Option<Result<CompetitorImport, String>> {
    let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let value: Value = serde_json::from_slice(trimmed).ok()?;
    let obj = value.as_object()?;
    try_parse_cold_turkey_object(obj)
}

#[derive(Default)]
struct LeechBlockSet {
    name: Option<String>,
    sites: String,
    regexp_block: Vec<String>,
    regexp_allow: Vec<String>,
    limit_mins: Option<String>,
    limit_period: Option<String>,
    unsupported_rules: usize,
}

fn parse_leechblock_key_index(key: &str, prefix: &str) -> Option<usize> {
    let rest = key.strip_prefix(prefix)?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: usize = rest.parse().ok()?;
    (idx >= 1).then_some(idx)
}

fn apply_leechblock_kv(
    key: &str,
    val: &str,
    sets: &mut BTreeMap<usize, LeechBlockSet>,
    saw_sites_key: &mut bool,
) {
    if let Some(n) = parse_leechblock_key_index(key, "sites") {
        *saw_sites_key = true;
        let entry = sets.entry(n).or_default();
        if !val.is_empty() {
            let sep = if entry.sites.is_empty() { "" } else { " " };
            entry.sites.push_str(sep);
            entry.sites.push_str(val);
        }
        return;
    }
    if val.is_empty() {
        return;
    }
    if let Some(n) = parse_leechblock_key_index(key, "setName") {
        sets.entry(n).or_default().name = Some(val.to_string());
    } else if let Some(n) = parse_leechblock_key_index(key, "limitMins") {
        sets.entry(n).or_default().limit_mins = Some(val.to_string());
    } else if let Some(n) = parse_leechblock_key_index(key, "limitPeriod") {
        sets.entry(n).or_default().limit_period = Some(val.to_string());
    } else if let Some(n) = parse_leechblock_key_index(key, "regexpBlock") {
        *saw_sites_key = true;
        sets.entry(n)
            .or_default()
            .regexp_block
            .push(val.to_string());
    } else if let Some(n) = parse_leechblock_key_index(key, "regexpAllow") {
        *saw_sites_key = true;
        sets.entry(n)
            .or_default()
            .regexp_allow
            .push(val.to_string());
    } else if let Some(n) = parse_leechblock_key_index(key, "times") {
        sets.entry(n).or_default().unsupported_rules += 1;
    }
}

fn parse_leechblock_usage_limit(
    limit_mins: Option<&str>,
    limit_period: Option<&str>,
) -> (bool, u32, u32, usize) {
    let Some(raw_mins) = limit_mins else {
        return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 0);
    };
    let trimmed = raw_mins.trim();
    if trimmed.is_empty() || trimmed == "0" {
        return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 0);
    }
    let Ok(mins) = trimmed.parse::<u32>() else {
        return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 1);
    };
    if mins == 0 {
        return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 0);
    }
    let period_mins = match limit_period.map(str::trim).filter(|s| !s.is_empty()) {
        None => DEFAULT_USAGE_LIMIT_PERIOD_MINUTES,
        Some(period)
            if period.eq_ignore_ascii_case("day") || period.eq_ignore_ascii_case("daily") =>
        {
            DEFAULT_USAGE_LIMIT_PERIOD_MINUTES
        }
        Some(period)
            if period.eq_ignore_ascii_case("hour") || period.eq_ignore_ascii_case("hourly") =>
        {
            60
        }
        Some(period)
            if period.eq_ignore_ascii_case("week") || period.eq_ignore_ascii_case("weekly") =>
        {
            7 * 24 * 60
        }
        Some(period) => {
            let Ok(secs) = period.parse::<u32>() else {
                return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 1);
            };
            if secs < 60 || !secs.is_multiple_of(60) {
                return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 1);
            }
            let p = secs / 60;
            if !(MIN_USAGE_LIMIT_PERIOD_MINUTES..=MAX_USAGE_LIMIT_PERIOD_MINUTES).contains(&p) {
                return (false, 0, DEFAULT_USAGE_LIMIT_PERIOD_MINUTES, 1);
            }
            p
        }
    };
    (true, mins.min(period_mins), period_mins, 0)
}

fn parse_leechblock_sets(text: &str) -> Option<BTreeMap<usize, LeechBlockSet>> {
    let mut sets: BTreeMap<usize, LeechBlockSet> = BTreeMap::new();
    let mut saw_sites_key = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        apply_leechblock_kv(key.trim(), val.trim(), &mut sets, &mut saw_sites_key);
    }

    saw_sites_key.then_some(sets)
}

fn build_leechblock_block(index: usize, set: LeechBlockSet) -> ParsedCompetitorBlock {
    let mut domains = CappedRuleSet::new(MAX_WEBSITES);
    let mut exceptions = CappedRuleSet::new(MAX_WEBSITES);
    let mut url_patterns = CappedRuleSet::new(MAX_URL_PATTERNS);
    let mut url_pattern_exceptions = CappedRuleSet::new(MAX_URL_PATTERNS);
    let has_rules =
        !set.sites.is_empty() || !set.regexp_block.is_empty() || !set.regexp_allow.is_empty();
    let mut tok_skipped = 0usize;

    for tok in set.sites.split_whitespace() {
        let (is_ex, raw) = match tok.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, tok),
        };
        match classify_import_website_rule(raw, false) {
            Some(ImportedWebsiteRule::Website(rule)) => {
                if is_ex {
                    exceptions.push_raw_pattern(rule);
                } else {
                    domains.push_raw_pattern(rule);
                }
            }
            Some(ImportedWebsiteRule::UrlPattern(pattern)) => {
                if is_ex {
                    url_pattern_exceptions.push_raw_pattern(pattern);
                } else {
                    url_patterns.push_raw_pattern(pattern);
                }
            }
            None => tok_skipped += 1,
        }
    }

    for raw in &set.regexp_block {
        url_patterns.push_regex_pattern(raw);
    }
    for raw in &set.regexp_allow {
        url_pattern_exceptions.push_regex_pattern(raw);
    }

    let (websites, domain_skipped) = domains.into_parts();
    let (website_exceptions, exception_skipped) = exceptions.into_parts();
    let (url_patterns, pattern_skipped) = url_patterns.into_parts();
    let (url_pattern_exceptions, pattern_ex_skipped) = url_pattern_exceptions.into_parts();
    let (usage_limit_enabled, usage_limit_minutes, usage_limit_period_minutes, limit_skipped) =
        parse_leechblock_usage_limit(set.limit_mins.as_deref(), set.limit_period.as_deref());
    let mut set_skipped =
        tok_skipped + domain_skipped + exception_skipped + pattern_skipped + pattern_ex_skipped;
    if has_rules {
        set_skipped += set.unsupported_rules + limit_skipped;
    }

    let domain_count = websites.len();
    let exception_count = website_exceptions.len();
    let url_pattern_count = url_patterns.len();
    let url_pattern_exception_count = url_pattern_exceptions.len();
    if domain_count == 0
        && exception_count == 0
        && url_pattern_count == 0
        && url_pattern_exception_count == 0
    {
        return ParsedCompetitorBlock {
            skipped: set_skipped,
            ..ParsedCompetitorBlock::default()
        };
    }

    let fallback = format!("LeechBlock Set {index}");
    let name = sanitize_block_name(set.name.as_deref(), &fallback);
    let block = ExportBlock {
        id: None,
        config: BlockConfig {
            name,
            websites,
            website_mode: WebsiteMode::Block,
            website_exceptions,
            url_patterns,
            url_pattern_exceptions,
            usage_limit_enabled,
            usage_limit_minutes,
            usage_limit_period_minutes,
            ..BlockConfig::default()
        },
        had_password: false,
    };
    ParsedCompetitorBlock {
        block: Some(block),
        domains: domain_count,
        exceptions: exception_count,
        url_patterns: url_pattern_count,
        url_pattern_exceptions: url_pattern_exception_count,
        window_titles: 0,
        apps: 0,
        usage_limits: usize::from(usage_limit_enabled),
        skipped: set_skipped,
    }
}

pub(crate) fn try_parse_leechblock(bytes: &[u8]) -> Option<Result<CompetitorImport, String>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let sets = parse_leechblock_sets(text)?;

    let mut acc = ImportAccumulator::default();
    for (n, set) in sets {
        acc.push_block(build_leechblock_block(n, set));
    }

    Some(acc.into_import(CompetitorFormat::LeechBlock, "LeechBlock"))
}

/// Convert a Cold Turkey Blocker (`.ctb` JSON) or LeechBlock NG
/// (`LeechBlockOptions.txt`) export into a DeepWork [`ExportBundle`].
///
/// Preserves supported website rules (including URL paths and simple path
/// wildcards), exceptions, Cold Turkey window titles and applications, and
/// LeechBlock daily usage limits while counting unsupported competitor features
/// (regexes, non-daily limits, folders, files, and schedules) as skipped.
pub fn parse_competitor_import(bytes: &[u8]) -> Result<CompetitorImport, String> {
    if let Some(res) = try_parse_cold_turkey(bytes) {
        return res;
    }
    if let Some(res) = try_parse_leechblock(bytes) {
        return res;
    }
    Err(UNRECOGNIZED_IMPORT_FORMAT_MSG.to_string())
}

fn flatten_competitor_import(comp: CompetitorImport) -> ParsedDomainList {
    let mut seen_domains: HashSet<String, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut seen_exceptions: HashSet<String, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut seen_url_patterns: HashSet<String, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut seen_url_pattern_exceptions: HashSet<String, BuildHasherDefault<FastHasher>> =
        HashSet::with_hasher(BuildHasherDefault::default());
    let mut domains = Vec::new();
    let mut exceptions = Vec::new();
    let mut url_patterns = Vec::new();
    let mut url_pattern_exceptions = Vec::new();
    for block in comp.bundle.blocks {
        domains.extend(
            block
                .config
                .websites
                .into_iter()
                .filter(|d| seen_domains.insert(d.clone())),
        );
        exceptions.extend(
            block
                .config
                .website_exceptions
                .into_iter()
                .filter(|e| seen_exceptions.insert(e.clone())),
        );
        url_patterns.extend(
            block
                .config
                .url_patterns
                .into_iter()
                .filter(|p| seen_url_patterns.insert(p.clone())),
        );
        url_pattern_exceptions.extend(
            block
                .config
                .url_pattern_exceptions
                .into_iter()
                .filter(|e| seen_url_pattern_exceptions.insert(e.clone())),
        );
    }
    ParsedDomainList {
        domains,
        exceptions,
        url_patterns,
        url_pattern_exceptions,
        skipped: comp.skipped_rules,
        ignored_window_titles: comp.imported_window_titles,
        ignored_apps: comp.imported_apps,
        ignored_usage_limits: comp.imported_usage_limits,
    }
}

/// Parse bytes from a website import file in the block editor.
///
/// Accepts Cold Turkey `.ctb` JSON, LeechBlock `LeechBlockOptions.txt`, or
/// line-based website lists (plain domains, URL path rules, hosts files,
/// Adblock rules, Cold Turkey `@@` exceptions, and LeechBlock `+domain`
/// exceptions).
pub fn parse_website_import_bytes(bytes: &[u8]) -> ParsedDomainList {
    if let Ok(comp) = parse_competitor_import(bytes) {
        return flatten_competitor_import(comp);
    }
    let text = String::from_utf8_lossy(bytes);
    parse_domain_list_with_exceptions(&text)
}
