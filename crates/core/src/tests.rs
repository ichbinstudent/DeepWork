use super::*;

/// `s` with every digit as 9 and every letter as a.
fn shape(s: &str) -> String {
    let shape = |c: char| match c {
        c if c.is_ascii_digit() => '9',
        c if c.is_alphabetic() => 'a',
        c => c,
    };
    s.chars().map(shape).collect()
}

#[test]
fn times() {
    let day = 86_400.0;
    assert_eq!(shape(&format_time(now())), "99:99");
    assert_eq!(shape(&format_time(now() + 3.0 * day)), "aaa 99:99");
    let later = shape(&format_time(now() + 40.0 * day));
    assert!(
        ["9 aaa 99:99", "99 aaa 99:99"].contains(&later.as_str()),
        "{later}"
    );
    assert_eq!(format_time(f64::MAX), "");
}

/// Schedules as `day from to` in hours of that day.
#[test]
fn schedule_descriptions() {
    let table = "
        # The same on one or two kinds of days
        0-4 9 17                        | Weekdays 09:00–17:00
        0-4 9 17, 5-6 10 15             | Weekdays 09:00–17:00, weekends 10:00–15:00
        0-0 0 1, 1-1 0 2                | Mon 00:00–01:00, Tue 00:00–02:00
        0-3 9 17                        | Mon–Thu 09:00–17:00
        0-0 9 10, 2-2 9 10              | Mon, Wed 09:00–10:00
        5-5 10 12                       | Sat 10:00–12:00
        0-0 0 168                       | All day, every day
        5-5 0 48                        | Weekends all day
                                        | No times selected
        # More than that is a number of hours
        0-0 9 10, 1-1 9 11, 2-2 9 12    | 6 h per week
        0-0 9 9.1, 1-1 9 9.2, 2-2 9 9.3 | 36 min per week
        # Nights stay in one piece, also Sunday's, which starts over on Monday
        0-0 0 6, 0-5 22 30, 6-6 22 24   | Every day 22:00–06:00
        4-4 22 26                       | Fri 22:00–02:00
        # Up to midnight isn't a night
        0-0 20 24                       | Mon 20:00–24:00
    ";
    for [times, description] in testing::rows(table) {
        let mut schedule = vec![];
        for times in times.split(", ").filter(|t| !t.is_empty()) {
            let [days, from, to] = times.split(' ').collect::<Vec<_>>().try_into().unwrap();
            let (first, last) = days.split_once('-').unwrap();
            let minutes = |hours: &str| (hours.parse::<f64>().unwrap() * 60.0).round() as u32;
            for day in first.parse::<u32>().unwrap()..=last.parse().unwrap() {
                schedule.push([minutes(from), minutes(to)].map(|m| day * 1440 + m));
            }
        }
        assert_eq!(describe_schedule(&schedule), description, "{times}");
    }
}

#[test]
fn durations() {
    let table = "
        3900 | 1 h 5 min
        3600 | 1 h
        172800 | 2 d
        176400 | 2 d 1 h
        59 | 59 s
    ";
    for [seconds, text] in testing::rows(table) {
        assert_eq!(format_duration(seconds.parse().unwrap()), text);
    }
    assert_eq!(format_clock(3725.0), "1:02:05");
    assert_eq!(format_clock(65.0), "01:05");
}

#[test]
fn compares_semantic_versions_numerically() {
    let table = "
        0.3.0   | 0.3.0   | Some(Equal)
        0.2.9   | 0.10.0  | Some(Less)
        1.0.0   | 0.99.99 | Some(Greater)
        0.3.1   | 0.3.0   | Some(Greater)
        0.3.0   | dev     | None
        0.3     | 0.3.0   | None
        0.3.0.1 | 0.3.0   | None
                | 0.3.0   | None
    ";
    for [a, b, order] in testing::rows(table) {
        assert_eq!(format!("{:?}", compare_versions(a, b)), order, "{a} {b}");
    }
}
