use super::*;
use deepwork_core::testing::rows;

fn bars(hours: &[f64]) -> Vec<Bar> {
    let last = hours.len().saturating_sub(1);
    let bar = |(i, hours): (usize, &f64)| Bar {
        label: if i == last {
            "Today".into()
        } else {
            format!("Dec {}", i + 1)
        },
        date: String::new(),
        hours: *hours,
        highlight: i == last,
    };
    hours.iter().enumerate().map(bar).collect()
}

#[test]
fn screen_readers_get_the_total_and_the_best_day() {
    let fortnight = [
        1.0, 2.0, 0.5, 3.25, 1.5, 0.0, 0.0, 2.0, 1.0, 2.5, 1.0, 0.75, 0.5, 1.0,
    ];
    for (hours, expected) in [
        (&[][..], "No focus data available."),
        (&[0.0; 14], "0m total across 14 days."),
        (
            &[0.0, 1.5, 0.5],
            "2h total across 3 days. Peak: 1h 30m on Dec 2.",
        ),
        (
            &fortnight,
            "17h total across 14 days. Peak: 3h 15m on Dec 4.",
        ),
    ] {
        let table = "Expand the daily focus table below for daily values.";
        assert_eq!(summarize(&bars(hours)), format!("{expected} {table}"));
    }
}

#[test]
fn the_axis_has_round_steps() {
    for [peak, ticks] in rows(
        "0    | 0m 15m 30m 45m 1h
         0.25 | 0m 5m 10m 15m 20m
         0.5  | 0m 10m 20m 30m 40m
         0.83 | 0m 15m 30m 45m 1h
         1.5  | 0m 30m 1h 1h 30m 2h
         3.25 | 0h 1h 2h 3h 4h
         5.5  | 0h 2h 4h 6h 8h
         10   | 0h 3h 6h 9h 12h
         20   | 0h 6h 12h 18h 24h
         30   | 0h 8h 16h 24h 32h",
    ) {
        let step = tick_step(&bars(&[0.1, peak.parse().unwrap()]));
        let step = if peak == "0" {
            tick_step(&bars(&[0.0]))
        } else {
            step
        };
        let labels: Vec<String> = (0..=4).map(|i| tick_label(step, i)).collect();
        assert_eq!(labels.join(" "), ticks, "{peak}");
    }
}

#[test]
fn finds_the_bar_at_the_pointer() {
    let plot = |count, w, h| Plot {
        area: Rect::new(40.0, 10.0, w, h),
        count,
    };
    for (count, w, h, x, y, expected) in [
        (14, 280.0, 186.0, 20.0, 100.0, None),
        (14, 280.0, 186.0, 45.0, 100.0, Some(0)),
        (14, 280.0, 186.0, 319.0, 100.0, Some(13)),
        (14, 280.0, 186.0, 100.0, 210.0, None),
        // Without any room, or without days.
        (14, 280.0, 0.0, 100.0, 10.0, None),
        (14, 0.0, 186.0, 40.0, 100.0, None),
        (0, 280.0, 186.0, 100.0, 100.0, None),
        // A year has more days than the chart has pixels.
        (365, 300.0, 186.0, 40.0, 100.0, Some(0)),
        (365, 300.0, 186.0, 340.0, 100.0, Some(364)),
        (400, 300.0, 186.0, 339.5, 100.0, Some(399)),
    ] {
        assert_eq!(
            plot(count, w, h).bar_at(x, y),
            expected,
            "{count} {w} {h} {x} {y}"
        );
    }
    for count in [365, 400] {
        let plot = plot(count, 300.0, 186.0);
        assert!(plot.slot() < 1.0 && plot.bar_width() >= 1.0);
        for i in 0..count {
            let x = plot.bar_x(i);
            assert!(
                x >= 40.0 && x + plot.bar_width() <= 340.0 + 1e-9,
                "{i} of {count}: {x}"
            );
        }
    }
}

#[test]
fn the_pointer_keeps_its_day_while_it_is_on_the_callout() {
    crate::util::tests::run_on_gtk_thread(|| {
        let chart = BarChart::new();
        chart.set(bars(&[1.0; 14]));
        chart.area.allocate(400, 300, -1, None);
        let slot = chart.plot(400.0, 300.0).slot();
        let x = |day: f64| chart.margins.get().left + slot * (day + 0.5);
        chart.point_at(x(3.0), 100.0);
        assert_eq!(chart.hovered.get(), Some(3));
        // On the way to the callout and on it, then on another day.
        let item = Rect::new(x(3.0) - 8.0, 60.0, 16.0, 80.0);
        let show = |day| {
            let callout = Rect::new(x(1.0), 30.0, x(5.0) - x(1.0), 24.0);
            chart.callout.borrow_mut().set_visible(day, callout, item);
        };
        show(3);
        for (day, y, expected) in [(3.0, 57.0, 3), (1.5, 40.0, 3), (7.0, 100.0, 7)] {
            chart.point_at(x(day), y);
            assert_eq!(chart.hovered.get(), Some(expected));
        }
        // Escape hides the callout, so it no longer keeps the pointer.
        show(7);
        assert!(chart.callout.borrow_mut().dismiss());
        chart.point_at(x(1.0), 40.0);
        assert_eq!(chart.hovered.get(), Some(1));
        // The days may become fewer.
        chart.set(bars(&[1.0]));
        assert_eq!(chart.hovered.get(), None);
    });
}
