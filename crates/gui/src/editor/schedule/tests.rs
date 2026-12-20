use super::{format_hm, parse_hm};

#[test]
fn parse_hm_accepts_valid_times() {
    assert_eq!(parse_hm("00:00", false), Ok(0));
    assert_eq!(parse_hm("00:01", false), Ok(1));
    assert_eq!(parse_hm("09:05", false), Ok(545));
    assert_eq!(parse_hm("9:05", false), Ok(545));
    assert_eq!(parse_hm(" 17:45 ", false), Ok(1065));
    assert_eq!(parse_hm("23:59", false), Ok(1439));
    assert_eq!(parse_hm("00:00", true), Ok(0));
    assert_eq!(parse_hm("23:59", true), Ok(1439));
    assert_eq!(parse_hm("24:00", true), Ok(1440));
    assert_eq!(format_hm(545), "09:05");
    assert_eq!(format_hm(1440), "24:00");
}

#[test]
fn parse_hm_rejects_24_00_for_start_and_out_of_range_times() {
    assert!(parse_hm("24:00", false).is_err());
    assert!(parse_hm("24:01", true).is_err());
    assert!(parse_hm("24:01", false).is_err());
    assert!(parse_hm("25:00", true).is_err());
    assert!(parse_hm("12:60", true).is_err());
    assert!(parse_hm("99:99", true).is_err());
}

#[test]
fn parse_hm_rejects_malformed_text() {
    for bad in [
        "", "   ", "09", "09:", ":30", "09:5", "009:00", "09:00:00", "-1:00", "+9:00", "ab:cd",
        "09.30", "noon",
    ] {
        assert!(parse_hm(bad, false).is_err(), "expected error for {bad:?}");
        assert!(parse_hm(bad, true).is_err(), "expected error for {bad:?}");
    }
}
