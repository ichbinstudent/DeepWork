//! Shared backup and third-party blocklist import decoding and summary formatting.

use std::fmt;
use std::io::Read;

use crate::lists::{self, CompetitorFormat, CompetitorImport};
use crate::protocol::{ExportBundle, ImportReport, MAX_IPC_FRAME};

/// Summary of a converted third-party blocker export (Cold Turkey Blocker or LeechBlock NG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompetitorSummary {
    pub format: CompetitorFormat,
    pub imported_domains: usize,
    pub imported_exceptions: usize,
    pub imported_url_patterns: usize,
    pub imported_url_pattern_exceptions: usize,
    pub imported_window_titles: usize,
    pub imported_apps: usize,
    pub imported_usage_limits: usize,
    pub skipped_rules: usize,
}

impl From<&CompetitorImport> for CompetitorSummary {
    fn from(import: &CompetitorImport) -> Self {
        Self {
            format: import.format,
            imported_domains: import.imported_domains,
            imported_exceptions: import.imported_exceptions,
            imported_url_patterns: import.imported_url_patterns,
            imported_url_pattern_exceptions: import.imported_url_pattern_exceptions,
            imported_window_titles: import.imported_window_titles,
            imported_apps: import.imported_apps,
            imported_usage_limits: import.imported_usage_limits,
            skipped_rules: import.skipped_rules,
        }
    }
}

/// Decoded import payload ready to send to the daemon, along with optional
/// third-party conversion metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedImport {
    pub bundle: ExportBundle,
    pub competitor: Option<CompetitorSummary>,
}

impl std::ops::Deref for LoadedImport {
    type Target = ExportBundle;

    fn deref(&self) -> &Self::Target {
        &self.bundle
    }
}

/// Error returned when reading or decoding a configuration backup or competitor export.
#[derive(Debug)]
pub enum ImportDecodeError {
    /// Failed to read bytes from the input stream.
    Io(std::io::Error),
    /// Input exceeded the [`MAX_IPC_FRAME`] transfer limit.
    TooLarge { max_bytes: usize },
    /// Input looked like a native DeepWork backup (`"format_version"`) but failed JSON decoding.
    InvalidBackupJson(serde_json::Error),
    /// Input could not be parsed as either a DeepWork backup or a supported competitor export.
    UnrecognizedFormat(String),
}

impl fmt::Display for ImportDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "cannot read input: {err}"),
            Self::TooLarge { max_bytes } => {
                write!(
                    f,
                    "backup file exceeds the {} MiB transfer limit",
                    max_bytes >> 20
                )
            }
            Self::InvalidBackupJson(err) => write!(f, "invalid backup JSON: {err}"),
            Self::UnrecognizedFormat(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ImportDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::InvalidBackupJson(err) => Some(err),
            Self::TooLarge { .. } | Self::UnrecognizedFormat(_) => None,
        }
    }
}

fn loaded_from_competitor(comp: CompetitorImport) -> LoadedImport {
    let summary = CompetitorSummary::from(&comp);
    LoadedImport {
        bundle: comp.bundle,
        competitor: Some(summary),
    }
}

/// Decode an in-memory DeepWork JSON backup or third-party blocker export,
/// enforcing the [`MAX_IPC_FRAME`] transfer size limit.
///
/// Strips any leading UTF-8 BOM, parses JSON payloads in a single pass when
/// the input begins with a JSON object (routing between native [`ExportBundle`]
/// and Cold Turkey `.ctb` based on `"format_version"`), and falls back to
/// LeechBlock text parsing for non-JSON inputs.
pub fn decode_import_bytes(bytes: &[u8]) -> Result<LoadedImport, ImportDecodeError> {
    if bytes.len() > MAX_IPC_FRAME {
        return Err(ImportDecodeError::TooLarge {
            max_bytes: MAX_IPC_FRAME,
        });
    }

    let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let starts_with_object =
        trimmed.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{');

    if starts_with_object {
        match serde_json::from_slice::<serde_json::Value>(trimmed) {
            Ok(value) => {
                if let Some(obj) = value.as_object() {
                    if obj.contains_key("format_version") {
                        return serde_json::from_value::<ExportBundle>(value)
                            .map(|bundle| LoadedImport {
                                bundle,
                                competitor: None,
                            })
                            .map_err(ImportDecodeError::InvalidBackupJson);
                    }
                    if let Some(res) = lists::try_parse_cold_turkey_object(obj) {
                        return res
                            .map(loaded_from_competitor)
                            .map_err(ImportDecodeError::UnrecognizedFormat);
                    }
                }
            }
            Err(json_err) => {
                if std::str::from_utf8(trimmed).is_ok_and(|s| s.contains("\"format_version\"")) {
                    return Err(ImportDecodeError::InvalidBackupJson(json_err));
                }
            }
        }
    }

    if let Some(res) = lists::try_parse_leechblock(trimmed) {
        return res
            .map(loaded_from_competitor)
            .map_err(ImportDecodeError::UnrecognizedFormat);
    }

    if std::str::from_utf8(trimmed).is_ok_and(|s| s.contains("\"format_version\""))
        && let Err(json_err) = serde_json::from_slice::<ExportBundle>(trimmed)
    {
        return Err(ImportDecodeError::InvalidBackupJson(json_err));
    }

    Err(ImportDecodeError::UnrecognizedFormat(
        lists::UNRECOGNIZED_IMPORT_FORMAT_MSG.to_string(),
    ))
}

/// Read up to `MAX_IPC_FRAME + 1` bytes from `reader` and decode it as a
/// DeepWork JSON backup or third-party blocker export.
pub fn read_bounded_import(mut reader: impl Read) -> Result<LoadedImport, ImportDecodeError> {
    let mut buf = Vec::new();
    reader
        .by_ref()
        .take(MAX_IPC_FRAME as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(ImportDecodeError::Io)?;
    decode_import_bytes(&buf)
}

fn plural_word(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural}")
    }
}

/// Build human-readable summary clauses for an [`ImportReport`].
///
/// Covers added/updated/unchanged blocks, applied settings, and merged
/// statistics days in a consistent order for all clients.
pub fn import_report_clauses(report: &ImportReport) -> Vec<String> {
    let mut parts = Vec::new();
    if report.blocks_added > 0 {
        parts.push(format!("{} added", report.blocks_added));
    }
    if report.blocks_updated > 0 {
        parts.push(format!("{} updated", report.blocks_updated));
    }
    if report.blocks_skipped > 0 {
        parts.push(format!("{} unchanged", report.blocks_skipped));
    }
    if report.settings_applied {
        parts.push("settings applied".into());
    }
    if report.stats_days_merged > 0 {
        parts.push(format!(
            "{} of statistics merged",
            plural_word(report.stats_days_merged, "day", "days")
        ));
    }
    parts
}

/// Build human-readable detail clauses for a [`CompetitorSummary`].
///
/// `item_singular` and `item_plural` let callers choose their surface noun
/// (e.g., `"domain"`/`"domains"` in the CLI or `"website"`/`"websites"` in the GUI).
pub fn competitor_summary_clauses(
    summary: &CompetitorSummary,
    item_singular: &str,
    item_plural: &str,
) -> Vec<String> {
    let mut parts = Vec::new();
    if summary.imported_domains > 0 {
        parts.push(plural_word(
            summary.imported_domains,
            item_singular,
            item_plural,
        ));
    }
    if summary.imported_exceptions > 0 {
        parts.push(plural_word(
            summary.imported_exceptions,
            "exception",
            "exceptions",
        ));
    }
    if summary.imported_url_patterns > 0 {
        parts.push(plural_word(
            summary.imported_url_patterns,
            "URL pattern",
            "URL patterns",
        ));
    }
    if summary.imported_url_pattern_exceptions > 0 {
        parts.push(plural_word(
            summary.imported_url_pattern_exceptions,
            "URL pattern exception",
            "URL pattern exceptions",
        ));
    }
    if summary.imported_window_titles > 0 {
        parts.push(plural_word(
            summary.imported_window_titles,
            "window title",
            "window titles",
        ));
    }
    if summary.imported_apps > 0 {
        parts.push(plural_word(summary.imported_apps, "app", "apps"));
    }
    if summary.imported_usage_limits > 0 {
        parts.push(plural_word(
            summary.imported_usage_limits,
            "usage limit",
            "usage limits",
        ));
    }
    if parts.is_empty() {
        parts.push(plural_word(0, item_singular, item_plural));
    }
    if summary.skipped_rules > 0 {
        parts.push(format!(
            "{} skipped",
            plural_word(
                summary.skipped_rules,
                "unsupported rule",
                "unsupported rules"
            )
        ));
    }
    parts
}

#[cfg(test)]
mod tests;
