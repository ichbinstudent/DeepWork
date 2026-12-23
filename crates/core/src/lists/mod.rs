//! Built-in filter lists and importing domain lists.
//!
//! A block references lists by id (see `BlockConfig::lists`), so the
//! contents stay current when DeepWork is updated. Application entries use
//! the same rules as user-entered apps: process names (matched against the
//! command name and executable), desktop / Flatpak app ids, and the package
//! family names (Windows) and bundle ids (macOS) of apps.

mod catalog;
mod competitor;
mod domain_list;
mod remote;

pub use catalog::{AppRule, FilterList, LISTS, Platforms, TargetOs, get};
pub use competitor::{
    CompetitorFormat, CompetitorImport, parse_competitor_import, parse_website_import_bytes,
};
pub(crate) use competitor::{
    UNRECOGNIZED_IMPORT_FORMAT_MSG, try_parse_cold_turkey_object, try_parse_leechblock,
};
pub use domain_list::{ParsedDomainList, parse_domain_list, parse_domain_list_with_exceptions};
pub use remote::{
    MAX_REMOTE_LIST_BYTES, MAX_REMOTE_URL_CHARS, ParsedRemoteUrl, RemoteListFetch,
    fetch_remote_bytes, fetch_remote_domain_list, is_forbidden_ip, read_bounded,
    validate_remote_list_url,
};

#[cfg(test)]
use crate::model::WebsiteMode;
#[cfg(test)]
use crate::protocol::EXPORT_FORMAT_VERSION;

#[cfg(test)]
mod tests;
