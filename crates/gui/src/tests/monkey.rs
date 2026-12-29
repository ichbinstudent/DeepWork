//! Uses the whole app at random, to find what makes it crash.
//!
//! Needs a service of its own (`DEEPWORK_SOCKET`), whose blocks it messes up, so it does nothing
//! without `DEEPWORK_MONKEY`: a number, and the same one does the same things again.
//! `.github/scripts/gui-monkey.sh` starts both.

use super::*;
use crate::util::tests::Find;
use deepwork_core::coach::{CoachIntervention, CoachStatus, CoachVisualState, TargetKind};
use gtk::glib::translate::IntoGlib;
use std::fmt::Write as _;

/// What a person might type, or paste by mistake.
const TEXTS: [&str; 34] = [
    "",
    " ",
    "Deep work",
    "news.test",
    "https://social.test/r/all?x=1#top",
    "*news*",
    "/^https?:\\/\\/(www\\.)?video\\.test\\/watch/",
    "/(unclosed/",
    "~a|b",
    "firefox",
    "Telegram.exe",
    "0",
    "1",
    "-1",
    "25",
    "61",
    "99999999999999999999",
    "3.5",
    "5, 1",
    "5,,1,x",
    "9:00",
    "17:30",
    "24:00",
    "25:99",
    "9pm",
    "2026-02-30",
    "2099-12-31",
    "#writing",
    "Größenänderung – „Über“ 100 % <b>&amp;</b>",
    "日本語のテキスト",
    "🦉👩‍👩‍👧‍👦🏳️‍🌈",
    "\u{202e}right to left\u{202c} e\u{301}",
    "one\ntwo\tthree",
    "%s%n{}\\x41'\"`$(true)",
];

/// Numbers that look random. The same seed gives the same ones (SplitMix64).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }

    fn pick<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.roll(all.len())].clone()
    }

    fn between(&mut self, from: f64, to: f64) -> f64 {
        from + (to - from) * self.roll(1001) as f64 / 1000.0
    }
}

/// What to do next, and how to say it.
type Step = (String, Box<dyn FnOnce()>);

fn step(what: impl Into<String>, act: impl FnOnce() + 'static) -> Option<Step> {
    Some((what.into(), Box::new(act)))
}

/// A widget as the log shows it.
fn name(w: &gtk::Widget) -> String {
    let mut name = w.type_().name().to_string();
    let label = w.downcast_ref::<gtk::Button>().and_then(|b| b.label());
    let label = label.or_else(|| {
        let row = w.downcast_ref::<adw::PreferencesRow>();
        row.map(|row| row.title())
    });
    let icon = w.downcast_ref::<gtk::Button>().and_then(|b| b.icon_name());
    for text in [label, w.tooltip_text(), icon, Some(w.widget_name())] {
        if let Some(text) = text.filter(|text| !text.is_empty() && *text != name) {
            let _ = write!(name, " {text:?}");
            return name;
        }
    }
    let around = std::iter::successors(w.parent(), |w| w.parent());
    let around: Vec<_> = around.take(4).map(|w| w.type_().name()).collect();
    format!("{name} in {}", around.join(" in "))
}

/// Something that the person at the computer could do with `w`.
fn step_with(dice: &mut Dice, w: &gtk::Widget) -> Option<Step> {
    let name = name(w);
    if let Some(menu) = w.downcast_ref::<gtk::MenuButton>() {
        return step(
            format!("open or close {name}"),
            with!([menu], move || menu.set_active(!menu.is_active())),
        );
    }
    if let Some(button) = w.downcast_ref::<gtk::Button>() {
        return step(
            format!("press {name}"),
            with!([button], move || button.emit_clicked()),
        );
    }
    if let Some(check) = w.downcast_ref::<gtk::CheckButton>() {
        return step(
            format!("tick {name}"),
            with!([check], move || check.set_active(!check.is_active())),
        );
    }
    if let Some(switch) = w.downcast_ref::<gtk::Switch>() {
        return step(
            format!("switch {name}"),
            with!([switch], move || switch.set_active(!switch.is_active())),
        );
    }
    if let Some(menu) = w.downcast_ref::<gtk::DropDown>() {
        let count = menu.model().map_or(0, |model| model.n_items());
        let choice = dice.roll(count.max(1) as usize) as u32;
        return step(
            format!("choose {choice} in {name}"),
            with!([menu], move || menu.set_selected(choice)),
        );
    }
    if let Some(row) = w.downcast_ref::<adw::ComboRow>() {
        let count = row.model().map_or(0, |model| model.n_items());
        let choice = dice.roll(count.max(1) as usize) as u32;
        return step(
            format!("choose {choice} in {name}"),
            with!([row], move || row.set_selected(choice)),
        );
    }
    if let Some(spin) = w.downcast_ref::<gtk::SpinButton>() {
        let (min, max) = spin.range();
        let value = dice.between(min, max).round();
        return step(
            format!("set {name} to {value}"),
            with!([spin], move || spin.set_value(value)),
        );
    }
    if let Some(scale) = w.downcast_ref::<gtk::Scale>() {
        let range = scale.adjustment();
        let value = dice.between(range.lower(), range.upper());
        return step(
            format!("move {name} to {value}"),
            with!([scale], move || scale.set_value(value)),
        );
    }
    if let Some(row) = w.downcast_ref::<adw::ExpanderRow>() {
        return step(
            format!("expand or collapse {name}"),
            with!([row], move || row.set_expanded(!row.is_expanded())),
        );
    }
    if let Some(text) = w.downcast_ref::<gtk::Text>() {
        return typing(dice, text);
    }
    if let Some(view) = w.downcast_ref::<gtk::TextView>() {
        let typed = dice.pick(&TEXTS);
        return step(
            format!("write {typed:?} in {name}"),
            with!([view], move || view.buffer().set_text(typed)),
        );
    }
    if let Some(calendar) = w.downcast_ref::<gtk::Calendar>() {
        let days = dice.roll(800) as i32 - 100;
        return step(
            format!("choose the day in {days} days"),
            with!([calendar], move || {
                if let Ok(day) = calendar.date().add_days(days) {
                    calendar.select_day(&day);
                    calendar.emit_by_name::<()>("day-selected", &[]);
                }
            }),
        );
    }
    if w.is::<gtk::DrawingArea>() {
        return step_in_drawing(dice, w);
    }
    let is_row = w
        .downcast_ref::<gtk::ListBoxRow>()
        .is_some_and(|row| row.is_activatable());
    if is_row || w.type_().name() == "GtkModelButton" {
        return step(
            format!("activate {name}"),
            with!([w], move || {
                w.activate();
            }),
        );
    }
    None
}

fn typing(dice: &mut Dice, text: &gtk::Text) -> Option<Step> {
    if !text.is_editable() {
        return None;
    }
    let is_long = dice.roll(20) == 0;
    // Sometimes what the dialog asks for, which is on a label in it.
    let shown = text.root().filter(|_| dice.roll(3) == 0);
    let shown: Vec<_> = shown.map_or(vec![], |root| {
        let labels = root.all::<gtk::Label>();
        let labels = labels.iter().filter(|label| label.is_mapped());
        labels.map(|label| label.label().to_string()).collect()
    });
    let typed = if is_long {
        "lang ".repeat(3000)
    } else if shown.is_empty() {
        dice.pick(&TEXTS).to_string()
    } else {
        dice.pick(&shown)
    };
    let one_by_one = dice.roll(4) == 0 && !is_long;
    let enter = dice.roll(2) == 0;
    let place = text.ancestor(adw::EntryRow::static_type());
    let place = name(place.as_ref().unwrap_or(text.upcast_ref()));
    let short: String = typed.chars().take(60).collect();
    let ending = if enter { ", then Enter" } else { "" };
    step(
        format!("type {short:?} in {place}{ending}"),
        with!([text], move || {
            if one_by_one {
                text.set_text("");
                for c in typed.chars() {
                    let mut end = text.text_length().into();
                    text.insert_text(&c.to_string(), &mut end);
                }
            } else {
                text.set_text(&typed);
            }
            if enter {
                text.emit_activate();
            }
        }),
    )
}

/// Points, clicks, drags or presses a key in something that we draw ourselves.
fn step_in_drawing(dice: &mut Dice, w: &gtk::Widget) -> Option<Step> {
    let controllers = w.observe_controllers();
    let controllers: Vec<gtk::EventController> = (0..controllers.n_items())
        .filter_map(|i| controllers.item(i).and_downcast())
        .collect();
    if controllers.is_empty() {
        return None;
    }
    let controller = dice.pick(&controllers);
    let (width, height) = (f64::from(w.width()), f64::from(w.height()));
    let mut point = || {
        (
            dice.between(-20.0, width + 20.0),
            dice.between(-20.0, height + 20.0),
        )
    };
    let ((x, y), (to_x, to_y)) = (point(), point());
    if controller.is::<gtk::GestureDrag>() {
        // Without an event there is no start point, so moving does nothing.
        return step(format!("drag from {x:.0}, {y:.0}"), move || {
            controller.emit_by_name::<()>("drag-begin", &[&x, &y]);
            controller.emit_by_name::<()>("drag-update", &[&(to_x - x), &(to_y - y)]);
            controller.emit_by_name::<()>("drag-end", &[&(to_x - x), &(to_y - y)]);
        });
    }
    if controller.is::<gtk::EventControllerMotion>() {
        let leaves = dice.roll(4) == 0;
        return step(format!("point at {x:.0}, {y:.0}"), move || {
            controller.emit_by_name::<()>("motion", &[&x, &y]);
            if leaves {
                controller.emit_by_name::<()>("leave", &[]);
            }
        });
    }
    if controller.is::<gtk::EventControllerKey>() {
        use gdk::{Key, ModifierType};
        let key = dice.pick(&[
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Home,
            Key::End,
            Key::Page_Up,
            Key::Page_Down,
            Key::space,
            Key::Return,
            Key::Escape,
            Key::Delete,
            Key::a,
        ]);
        let mods = dice.pick(&[ModifierType::empty(), ModifierType::SHIFT_MASK]);
        return step(format!("press {key:?} with {mods:?}"), move || {
            let code = 0u32;
            controller.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &code, &mods]);
        });
    }
    None
}

/// What the tray menu can do, with one of the blocks.
fn tray_action(dice: &mut Dice, id: String) -> Action {
    let minutes = dice.pick(&[1, 5, 25, 60]);
    match dice.roll(19) {
        0 => Action::Start(id, minutes),
        1 => Action::StartCustom(id),
        2 => Action::AddTime(id, minutes),
        3 => Action::Stop(id),
        4 => Action::Unlock(id),
        5 => Action::Break(id),
        6 => Action::EndBreak(id),
        7 => Action::Freeze(minutes),
        8 => Action::SkipNextFreeze,
        9 => Action::ResumeFreezeSchedule,
        10 => Action::PauseSchedule(id),
        11 => Action::SkipNextSchedule(id),
        12 => Action::ResumeSchedule(id),
        13 => Action::ToggleTimer,
        14 => Action::ToggleAudioMute,
        15 => Action::StartCoach,
        16 => Action::StopCoach,
        17 => Action::ReviewCoach,
        _ => Action::ToggleMiniTimer,
    }
}

/// A session of the coach, as if somebody was at the computer.
fn coach_session(dice: &mut Dice, now: f64) -> CoachStatus {
    let visual_state = dice.pick(&[
        CoachVisualState::Focused,
        CoachVisualState::Grace,
        CoachVisualState::AmbientDrift,
        CoachVisualState::HighSwitching,
        CoachVisualState::Friction,
        CoachVisualState::HardBlocked,
    ]);
    let title = dice.pick(&TEXTS).to_string();
    let question = make!(
        CoachIntervention, id: format!("question-{}", dice.roll(1000)), session_id: "monkey",
        target_kind: dice.pick(&[TargetKind::Domain, TargetKind::App]),
        target_key: "video.test", display_label: "video.test", title: title.clone(),
        session_intent: "Write the report", triggered_at: now, snooze_minutes: 5,
        by_meaning: dice.roll(2) == 0, in_browser_overlay: dice.roll(4) == 0,
    );
    let asks = visual_state == CoachVisualState::Friction;
    make!(
        CoachStatus, session_id: "monkey", intent: title, started_at: now - 600.0,
        planned_end_at: now + dice.between(-60.0, 6000.0), visual_state: visual_state,
        focus_secs: dice.roll(9000) as u64, drift_secs: dice.roll(9000) as u64,
        since_break_secs: dice.roll(9000) as u64, distraction_secs: dice.roll(900) as u64,
        distraction_count: dice.roll(9) as u32, active_target: Some("video.test".to_string()),
        pending_intervention: asks.then_some(question), parked_count: dice.roll(4),
        desktop_tracking_available: true,
    )
}

fn event(dice: &mut Dice, block: &str) -> Event {
    let kind = dice.pick(&[
        "block_started",
        "block_ended",
        "block_warning",
        "break_started",
        "freeze_warning",
        "cooldown_ready",
        "usage_limit_reached",
        "coach_ambient_drift",
        "coach_break",
        "coach_hard_block",
        "coach_session_ended",
        "something_new",
    ]);
    let (title, body) = (dice.pick(&TEXTS), dice.pick(&TEXTS));
    make!(
        Event, seq: 1 + dice.roll(1000) as u64, kind: kind, title: title, body: body,
        block_id: Some(block.to_string()),
    )
}

/// Something that happens to the app as a whole.
fn step_around(dice: &mut Dice, app: &Rc<App>) -> Option<Step> {
    let ctx = app.show(None);
    let status = app.store.status();
    let ids: Vec<_> = status.iter().flat_map(|status| &status.blocks).collect();
    let id = match ids[..] {
        [] => "gone".to_string(),
        _ => dice.pick(&ids).id.clone(),
    };
    let app = app.clone();
    match dice.roll(12) {
        0 | 1 => {
            let action = tray_action(dice, id);
            step(format!("tray: {action:?}"), move || app.handle(action))
        }
        2..=4 => {
            let keys = APP_ACCELERATORS.map(|(action, _)| action);
            let keys: Vec<_> = keys.into_iter().filter(|a| a.starts_with("win.")).collect();
            let action = dice.pick(&keys);
            step(format!("shortcut: {action}"), move || {
                let _ = WidgetExt::activate_action(&ctx.window, action, None);
            })
        }
        5 => {
            let (width, height) = (320 + dice.roll(1300) as i32, 480 + dice.roll(700) as i32);
            step(format!("resize to {width} x {height}"), move || {
                ctx.window.set_default_size(width, height)
            })
        }
        6 => step("close the window and open it again", move || {
            ctx.window.close();
            pump_events();
            app.show(None);
        }),
        7 => {
            let scheme = dice.pick(&[adw::ColorScheme::ForceDark, adw::ColorScheme::Default]);
            step(format!("{scheme:?}"), move || {
                adw::StyleManager::default().set_color_scheme(scheme)
            })
        }
        8 => step("the service is gone for a moment", move || {
            let error = Err(ClientError::ServiceNotRunning);
            app.store.set_status(error, false);
        }),
        9 => {
            let event = event(dice, &id);
            step(format!("news: {event:?}"), move || app.notify(vec![event]))
        }
        10 => {
            let mut status = (*status?).clone();
            status.coach = Some(coach_session(dice, deepwork_core::now()));
            let state = status.coach.as_ref().map(|coach| coach.visual_state);
            step(format!("coach: {state:?}"), move || {
                app.store.set_status(Ok(status), false)
            })
        }
        _ => {
            let action = dice.pick(&["about", "shortcuts", "blocking-limits"]);
            step(format!("menu: {action}"), move || {
                app.app.activate_action(action, None)
            })
        }
    }
}

/// Cancels the dialogs for choosing a file, which are those of Windows there.
#[cfg(windows)]
fn cancel_native_dialogs() {
    use ::windows::Win32::Foundation::{LPARAM, WPARAM};
    use ::windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };
    use ::windows::core::w;

    let mut last = None;
    // SAFETY: Plain calls with handles that Windows checks. `pid` outlives its call.
    unsafe {
        while let Ok(dialog) = FindWindowExW(None, last, w!("#32770"), None) {
            let mut pid = 0;
            GetWindowThreadProcessId(dialog, Some(&mut pid));
            if pid == std::process::id() {
                let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            last = Some(dialog);
        }
    }
}

/// The windows on the screen.
fn windows() -> Vec<gtk::Window> {
    let windows = gtk::Window::list_toplevels();
    let windows = windows.into_iter().filter_map(|w| w.downcast().ok());
    windows
        .filter(|window: &gtk::Window| window.is_mapped())
        .collect()
}

/// A dialog of GTK for choosing a file, or what it complains about. That one is on top and
/// belongs to the other, which would take it along.
fn gtks_dialog() -> Option<gtk::Window> {
    let find = |prefix| {
        let is_it = |window: &gtk::Window| window.type_().name().starts_with(prefix);
        windows().into_iter().find(is_it)
    };
    find("GtkMessageDialog").or_else(|| find("GtkFileChooser"))
}

/// Cancels the dialogs that aren't ours.
fn cancel_other_dialogs() {
    #[cfg(windows)]
    cancel_native_dialogs();
    while gtks_dialog().is_some() {
        // GTK goes on reading the folder after its dialog is gone, and may crash then.
        work(Duration::from_millis(500));
        if let Some(dialog) = gtks_dialog() {
            let cancel = gtk::ResponseType::Cancel.into_glib();
            dialog.emit_by_name::<()>("response", &[&cancel]);
        }
        // Until it is gone, because GTK can't bear a second answer.
        work(Duration::from_millis(100));
    }
}

fn next_step(dice: &mut Dice, app: &Rc<App>) -> Option<Step> {
    if dice.roll(12) == 0 {
        return step_around(dice, app);
    }
    cancel_other_dialogs();
    let windows = windows();
    if windows.is_empty() {
        let app = app.clone();
        return step("open the window", move || drop(app.show(None)));
    }
    let window = dice.pick(&windows);
    let dialog = window
        .downcast_ref::<adw::ApplicationWindow>()
        .and_then(|window| window.visible_dialog());
    if let Some(dialog) = &dialog
        && dice.roll(25) == 0
    {
        return step(
            format!("close the dialog {:?}", dialog.title()),
            with!([dialog], move || {
                dialog.close();
            }),
        );
    }
    let root = dialog.map_or(window.upcast(), |dialog| dialog.upcast::<gtk::Widget>());
    let widgets = root.all::<gtk::Widget>();
    let widgets: Vec<_> = widgets
        .into_iter()
        .filter(|w| w.is_mapped() && w.is_sensitive())
        .collect();
    (0..60).find_map(|_| {
        let widget = dice.pick(&widgets);
        step_with(dice, &widget)
    })
}

/// What called what, without the runtime and the places in the source.
fn functions_on_the_stack() -> Vec<String> {
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let others = [
        "at ",
        "<unknown>",
        "std::",
        "<std::",
        "core::",
        "<core::",
        "<alloc::",
        "__rust",
    ];
    let functions = trace.lines().map(|line| {
        let line = line.trim();
        line.split_once(": ").map_or(line, |(_, function)| function)
    });
    functions
        .filter(|function| !others.iter().any(|other| function.starts_with(other)))
        .map(String::from)
        .collect()
}

/// Ends the test at the first critical message that the app is involved in, and tells what led to
/// it. GTK and libadwaita have some of their own, such as when a file dialog is closed.
fn stop_at_critical_messages() {
    let is_ours = |function: &String| {
        let is_test = function.contains("::tests::") || function.contains("deepwork_core::testing");
        function.contains("deepwork") && !is_test
    };
    // Menus beyond the edge of the display that nobody sees (Broadway) are on no monitor.
    let is_expected = |field: &glib::LogField| {
        let text = field.value_str().unwrap_or_default();
        text.starts_with("gdk_monitor_get_geometry: assertion")
    };
    glib::log_set_writer_func(move |level, fields| {
        let output = glib::log_writer_default(level, fields);
        let is_critical = matches!(level, glib::LogLevel::Critical | glib::LogLevel::Error);
        if is_critical && !fields.iter().any(is_expected) {
            let functions = functions_on_the_stack();
            // On Windows, this handles the events that are waiting, as the main loop does.
            let is_loop =
                |function: &String| cfg!(windows) && function.contains("GtkWindowExt>::present");
            let mut involved = functions.iter().take_while(|function| !is_loop(function));
            if involved.any(is_ours) {
                eprintln!("{}", functions.join("\n"));
                // Again, below the long list.
                glib::log_writer_default(level, fields);
                std::process::abort();
            }
        }
        output
    });
}

/// Lets the app work for a moment.
fn work(time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        pump_events();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn survives_random_use() {
    let Some(seed) = std::env::var("DEEPWORK_MONKEY").ok() else {
        return;
    };
    let seed: u64 = seed.parse().expect("DEEPWORK_MONKEY is a number");
    let seconds = std::env::var("DEEPWORK_MONKEY_SECONDS").ok();
    let seconds = seconds.map_or(60, |s| s.parse().expect("DEEPWORK_MONKEY_SECONDS"));
    assert!(std::env::var_os("DEEPWORK_SOCKET").is_some());
    run_on_gtk_thread(move || {
        gio::resources_register_include!("deepwork.gresource").expect("embedded resources");
        stop_at_critical_messages();
        load_style();
        let gapp = adw::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        gapp.register(gio::Cancellable::NONE).unwrap();
        let audio = AudioController::new_for_test(AudioPrefs::default());
        let app = App::new(gapp.clone(), Rc::new(Store::new()), audio, true);
        register_app_actions(&gapp, &app);
        start_background_services(&gapp, &app);
        app.show(None);
        let is_online = || app.store.online();
        wait_for(is_online);

        let mut dice = Dice(seed);
        let (start, mut count) = (Instant::now(), 0);
        while start.elapsed().as_secs() < seconds {
            let Some((what, act)) = next_step(&mut dice, &app) else {
                work(Duration::from_millis(5));
                continue;
            };
            count += 1;
            // Before it, so that the last line is the one that crashed the app.
            eprintln!("monkey {count}: {what}");
            act();
            // Sometimes the service has answered before the next step, sometimes not.
            work(Duration::from_millis(dice.pick(&[0, 2, 10, 40])));
        }
        work(Duration::from_secs(3));
        assert!(is_online(), "{:?}", app.store.error());
        assert!(count > 100, "only {count} steps");
        println!("monkey {seed}: {count} steps");
        app.show(Some("focus"));
        gapp.windows().iter().for_each(|window| window.destroy());
        work(Duration::from_millis(200));
    });
}
