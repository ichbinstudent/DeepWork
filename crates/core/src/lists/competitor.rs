//! Third-party blocker import parsers (Cold Turkey Blocker and LeechBlock NG).

use std::collections::{BTreeMap, HashSet};
use std::hash::BuildHasherDefault;

use serde_json::Value;

use super::domain_list::{
    FastHasher, ParsedDomainList, normalize_strict_domain, parse_domain_list_with_exceptions,
};
use crate::model::{BlockConfig, MAX_BLOCK_NAME_CHARS, MAX_WEBSITES, Settings, WebsiteMode};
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
    pub skipped_rules: usize,
}

/// Deduplicating domain collector that enforces [`MAX_WEBSITES`] and tracks skipped entries.
struct CappedDomainSet {
    seen: HashSet<String, BuildHasherDefault<FastHasher>>,
    items: Vec<String>,
    skipped: usize,
}

impl CappedDomainSet {
    fn new() -> Self {
        Self {
            seen: HashSet::with_hasher(BuildHasherDefault::default()),
            items: Vec::new(),
            skipped: 0,
        }
    }

    fn insert(&mut self, domain: String) {
        if !self.seen.insert(domain.clone()) {
            return;
        }
        if self.items.len() < MAX_WEBSITES {
            self.items.push(domain);
        } else {
            self.skipped += 1;
        }
    }

    fn push_normalized(&mut self, raw: &str) {
        if let Some(d) = normalize_strict_domain(raw, false) {
            self.insert(d.into_owned());
        } else {
            self.skipped += 1;
        }
    }

    fn into_parts(self) -> (Vec<String>, usize) {
        (self.items, self.skipped)
    }
}

#[derive(Default)]
struct ImportAccumulator {
    blocks: Vec<ExportBlock>,
    imported_domains: usize,
    imported_exceptions: usize,
    skipped_rules: usize,
}

impl ImportAccumulator {
    fn push_block(
        &mut self,
        block: Option<ExportBlock>,
        domains: usize,
        exceptions: usize,
        skipped: usize,
    ) {
        if let Some(b) = block {
            self.blocks.push(b);
        }
        self.imported_domains += domains;
        self.imported_exceptions += exceptions;
        self.skipped_rules += skipped;
    }

    fn push_cold_turkey_block(&mut self, obj: &serde_json::Map<String, Value>, default_name: &str) {
        let (block, domains, exceptions, skipped) = parse_cold_turkey_block(obj, default_name);
        self.push_block(block, domains, exceptions, skipped);
    }

    fn into_import(
        self,
        format: CompetitorFormat,
        empty_label: &str,
    ) -> Result<CompetitorImport, String> {
        if self.blocks.is_empty() {
            return Err(if self.skipped_rules > 0 {
                format!(
                    "No supported websites found in {empty_label} export ({} unsupported rules skipped)",
                    self.skipped_rules
                )
            } else {
                format!("No supported websites found in {empty_label} export")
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
    ["web", "websites", "sites", "exceptions", "webExceptions"]
        .iter()
        .any(|k| obj.get(*k).is_some_and(Value::is_array))
}

fn ingest_cold_turkey_item(
    item: &Value,
    exceptions_only: bool,
    is_whitelist: bool,
    domains: &mut CappedDomainSet,
    exceptions: &mut CappedDomainSet,
    skipped: &mut usize,
) {
    let Some(raw) = item.as_str() else {
        *skipped += 1;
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
        exceptions.push_normalized(stripped.unwrap_or(trimmed));
    } else {
        domains.push_normalized(trimmed);
    }
}

fn ingest_cold_turkey_entries(
    obj: &serde_json::Map<String, Value>,
    keys: &[&str],
    exceptions_only: bool,
    is_whitelist: bool,
    domains: &mut CappedDomainSet,
    exceptions: &mut CappedDomainSet,
    skipped: &mut usize,
) {
    for key in keys {
        let Some(arr) = obj.get(*key).and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            ingest_cold_turkey_item(
                item,
                exceptions_only,
                is_whitelist,
                domains,
                exceptions,
                skipped,
            );
        }
    }
}

fn parse_cold_turkey_block(
    obj: &serde_json::Map<String, Value>,
    default_name: &str,
) -> (Option<ExportBlock>, usize, usize, usize) {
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

    let mut domains = CappedDomainSet::new();
    let mut exceptions = CappedDomainSet::new();
    let mut skipped = 0usize;

    ingest_cold_turkey_entries(
        obj,
        &["web", "websites", "sites"],
        false,
        is_whitelist,
        &mut domains,
        &mut exceptions,
        &mut skipped,
    );
    ingest_cold_turkey_entries(
        obj,
        &["exceptions", "webExceptions", "allow"],
        true,
        is_whitelist,
        &mut domains,
        &mut exceptions,
        &mut skipped,
    );

    let (websites, domain_skipped) = domains.into_parts();
    let (website_exceptions, exception_skipped) = exceptions.into_parts();
    skipped += domain_skipped + exception_skipped;

    skipped += count_unsupported_json_field(
        obj,
        &[
            "win",
            "windows",
            "windowTitles",
            "apps",
            "applications",
            "exe",
            "folders",
            "files",
            "schedule",
            "schedules",
            "timers",
        ],
    );

    let domain_count = websites.len();
    let exception_count = website_exceptions.len();
    if domain_count == 0 && exception_count == 0 {
        return (None, 0, 0, skipped);
    }

    let block = ExportBlock {
        id: None,
        config: BlockConfig {
            name,
            websites,
            website_mode,
            website_exceptions,
            ..BlockConfig::default()
        },
        had_password: false,
    };
    (Some(block), domain_count, exception_count, skipped)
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
    } else if let Some(n) = parse_leechblock_key_index(key, "times")
        .or_else(|| parse_leechblock_key_index(key, "regexpBlock"))
        .or_else(|| parse_leechblock_key_index(key, "regexpAllow"))
    {
        sets.entry(n).or_default().unsupported_rules += 1;
    } else if let Some(n) = parse_leechblock_key_index(key, "limitMins")
        && val != "0"
    {
        sets.entry(n).or_default().unsupported_rules += 1;
    }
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

fn build_leechblock_block(
    index: usize,
    set: LeechBlockSet,
) -> (Option<ExportBlock>, usize, usize, usize) {
    let mut domains = CappedDomainSet::new();
    let mut exceptions = CappedDomainSet::new();
    let has_sites = !set.sites.is_empty();

    for tok in set.sites.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('+') {
            exceptions.push_normalized(rest);
        } else {
            domains.push_normalized(tok);
        }
    }

    let (websites, domain_skipped) = domains.into_parts();
    let (website_exceptions, exception_skipped) = exceptions.into_parts();
    let mut set_skipped = domain_skipped + exception_skipped;
    if has_sites {
        set_skipped += set.unsupported_rules;
    }

    let domain_count = websites.len();
    let exception_count = website_exceptions.len();
    if domain_count == 0 && exception_count == 0 {
        return (None, 0, 0, set_skipped);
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
            ..BlockConfig::default()
        },
        had_password: false,
    };
    (Some(block), domain_count, exception_count, set_skipped)
}

pub(crate) fn try_parse_leechblock(bytes: &[u8]) -> Option<Result<CompetitorImport, String>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let sets = parse_leechblock_sets(text)?;

    let mut acc = ImportAccumulator::default();
    for (n, set) in sets {
        let (block, domains, exceptions, skipped) = build_leechblock_block(n, set);
        acc.push_block(block, domains, exceptions, skipped);
    }

    Some(acc.into_import(CompetitorFormat::LeechBlock, "LeechBlock"))
}

/// Convert a Cold Turkey Blocker (`.ctb` JSON) or LeechBlock NG
/// (`LeechBlockOptions.txt`) export into a DeepWork [`ExportBundle`].
///
/// Preserves blocked domains and website exceptions while skipping unsupported
/// competitor features (regexes, URL paths, window titles, apps, and schedules).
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
    let mut domains = Vec::new();
    let mut exceptions = Vec::new();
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
    }
    ParsedDomainList {
        domains,
        exceptions,
        skipped: comp.skipped_rules,
    }
}

/// Parse bytes from a website import file in the block editor.
///
/// Accepts Cold Turkey `.ctb` JSON, LeechBlock `LeechBlockOptions.txt`, or
/// line-based domain lists (plain domains, hosts files, Adblock rules, Cold
/// Turkey `@@` exceptions, and LeechBlock `+domain` exceptions).
pub fn parse_website_import_bytes(bytes: &[u8]) -> ParsedDomainList {
    if let Ok(comp) = parse_competitor_import(bytes) {
        return flatten_competitor_import(comp);
    }
    let text = String::from_utf8_lossy(bytes);
    parse_domain_list_with_exceptions(&text)
}
