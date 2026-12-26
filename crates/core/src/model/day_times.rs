//! When on a day something was: pairs of minutes since midnight, from and until, in
//! order and with time in between.

const DAY: u32 = 1440;

/// Adds one minute. Usually it's the one after the last.
pub fn add_minute(times: &mut Vec<[u32; 2]>, minute: u32) {
    match times.last_mut() {
        Some([from, until]) if (*from..*until).contains(&minute) => {}
        Some([_, until]) if *until == minute && minute < DAY => *until += 1,
        _ => add_times(times, &[[minute, minute.saturating_add(1)]]),
    }
}

/// Adds what is in `more`, and puts `times` in order.
pub fn add_times(times: &mut Vec<[u32; 2]>, more: &[[u32; 2]]) {
    times.extend_from_slice(more);
    let mut all = std::mem::take(times);
    all.sort_unstable();
    for [from, until] in all {
        let until = until.min(DAY);
        match times.last_mut() {
            _ if from >= until => {}
            Some(last) if from <= last[1] => last[1] = last[1].max(until),
            _ => times.push([from, until]),
        }
    }
}
