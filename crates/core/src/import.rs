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
    pub skipped_rules: usize,
}

impl From<&CompetitorImport> for CompetitorSummary {
    fn from(import: &CompetitorImport) -> Self {
        Self {
            format: import.format,
            imported_domains: import.imported_domains,
            imported_exceptions: import.imported_exceptions,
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

/// Decode an in-memory DeepWork JSON backup or third-party blocker export,
/// enforcing the [`MAX_IPC_FRAME`] transfer size limit.
pub fn decode_import_bytes(bytes: &[u8]) -> Result<LoadedImport, ImportDecodeError> {
    if bytes.len() > MAX_IPC_FRAME {
        return Err(ImportDecodeError::TooLarge {
            max_bytes: MAX_IPC_FRAME,
        });
    }
    match serde_json::from_slice::<ExportBundle>(bytes) {
        Ok(bundle) => Ok(LoadedImport {
            bundle,
            competitor: None,
        }),
        Err(json_err) => match lists::parse_competitor_import(bytes) {
            Ok(comp) => {
                let summary = CompetitorSummary::from(&comp);
                Ok(LoadedImport {
                    bundle: comp.bundle,
                    competitor: Some(summary),
                })
            }
            Err(comp_err) => {
                if std::str::from_utf8(bytes).is_ok_and(|s| s.contains("\"format_version\"")) {
                    Err(ImportDecodeError::InvalidBackupJson(json_err))
                } else {
                    Err(ImportDecodeError::UnrecognizedFormat(comp_err))
                }
            }
        },
    }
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
            "{} merged",
            plural_word(report.stats_days_merged, "stats day", "stats days")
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
    let mut parts = vec![plural_word(
        summary.imported_domains,
        item_singular,
        item_plural,
    )];
    if summary.imported_exceptions > 0 {
        parts.push(plural_word(
            summary.imported_exceptions,
            "exception",
            "exceptions",
        ));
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
