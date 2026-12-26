use super::*;
use crate::testing::{changed, rows};

mod block;
mod custom_lists;
mod day_times;
mod lock;
mod schedule;
mod settings;
mod validation;

/// `"16 09:00"`: a time in November 2026 (the 16th is a Monday) in the pinned
/// time zone; pins UTC if there's none.
fn at(day_and_time: &str) -> f64 {
    if super::schedule::PINNED_ZONE.with_borrow(Option::is_none) {
        pin_zone(jiff::tz::TimeZone::UTC);
    }
    let time: jiff::civil::DateTime = format!("2026-11-{day_and_time}").parse().unwrap();
    time.to_zoned_datetime(current_zone())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

/// Hours of the week as minutes.
fn hours(ranges: &[[u32; 2]]) -> Vec<[u32; 2]> {
    ranges.iter().map(|r| r.map(|h| h * 60)).collect()
}

/// A block that is on in these hours of the week.
fn weekly(ranges: &[[u32; 2]]) -> Block {
    block(make!(BlockConfig, schedule: hours(ranges), schedule_enabled: true))
}

fn validate_config(c: BlockConfig) -> Result<BlockConfig, ValidationError> {
    validate_config_at(c, crate::now())
}

fn validate_config_at(c: BlockConfig, now: f64) -> Result<BlockConfig, ValidationError> {
    validate_config_with_lists_at(c, &[], now)
}

fn weakening_reasons(
    old: &BlockConfig,
    new: &BlockConfig,
    password_change: bool,
) -> Vec<&'static str> {
    weakening_reasons_with(old, new, &[], &[], password_change)
}

fn normalize_app(raw: &str) -> Result<String, ValidationError> {
    normalize_app_rule(raw, AppMode::Block)
}

fn normalize_domain(raw: &str) -> Result<String, ValidationError> {
    normalize_domain_cow(raw).map(std::borrow::Cow::into_owned)
}

fn block(cfg: BlockConfig) -> Block {
    Block::new(validate_config(cfg).unwrap())
}

/// `block` with other fields: JSON of its config and its runtime state.
fn with(block: &Block, config: &str, rt: &str) -> Block {
    let config = std::sync::Arc::new(changed(&*block.config, config));
    Block {
        config,
        rt: changed(&block.rt, rt),
        ..block.clone()
    }
}
