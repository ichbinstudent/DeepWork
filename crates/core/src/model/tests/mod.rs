use super::*;

mod block;
mod custom_lists;
mod lock;
mod schedule;
mod settings;
mod validation;

// 2026-11-16 is a Monday.
const MON: u32 = 16;

/// Local timestamp for a given date and time.
fn ts(y: i32, m: u32, d: u32, h: u32, min: u32) -> f64 {
    jiff::civil::date(y as i16, m as i8, d as i8)
        .at(h as i8, min as i8, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

fn ts_in(y: i32, m: u32, d: u32, h: u32, min: u32, zone: &TimeZone) -> f64 {
    jiff::civil::date(y as i16, m as i8, d as i8)
        .at(h as i8, min as i8, 0, 0)
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp()
        .as_second() as f64
}

fn block(cfg: BlockConfig) -> Block {
    Block::new(validate_config(cfg).unwrap())
}
