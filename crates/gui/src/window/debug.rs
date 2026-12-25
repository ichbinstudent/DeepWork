//! Screenshot, page-navigation, and frame-rate debug hooks.
//!
//! Kept compiled and active in release builds so CI can take screenshots of the real program.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;

use super::ctx::Ctx;

const DEBUG_SHOT_INITIAL_DELAY: Duration = Duration::from_millis(2500);
const DEBUG_SHOT_PAGE_DELAY: Duration = Duration::from_millis(250);
const DEBUG_SHOT_POLL_INTERVAL: Duration = Duration::from_millis(250);
pub(super) const DEBUG_SHOT_DEADLINE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DebugShotTarget {
    pub(super) page: Option<String>,
    pub(super) path: PathBuf,
}

pub(super) fn parse_debug_pages(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(super) fn resolve_debug_shot_plan(
    pages_env: Option<&str>,
    shot_env: Option<&str>,
) -> Vec<DebugShotTarget> {
    let Some(shot) = shot_env.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    if let Some(pages) = pages_env.map(parse_debug_pages).filter(|p| !p.is_empty()) {
        let dir = Path::new(shot);
        return pages
            .into_iter()
            .map(|page| {
                let path = dir.join(format!("{page}.png"));
                DebugShotTarget {
                    page: Some(page),
                    path,
                }
            })
            .collect();
    }
    vec![DebugShotTarget {
        page: None,
        path: PathBuf::from(shot),
    }]
}

/// Development aid: `DEEPWORK_DEBUG_PAGE=stats`, `DEEPWORK_DEBUG_PAGES=focus,freeze,stats,settings`,
/// `DEEPWORK_DEBUG_OPEN=edit|start|unlock|apps|new`, and `DEEPWORK_DEBUG_SHOT=/path.png`
/// (or an output directory when `DEEPWORK_DEBUG_PAGES` is set) render the window to PNG(s)
/// and quit. `DEEPWORK_DEBUG_FPS=1` redraws the window every frame for 3 seconds (about
/// what scrolling costs), prints the frame rate and quits.
/// Kept in release builds so CI can take screenshots of the real program.
pub(super) fn debug_hooks(ctx: &Rc<Ctx>) {
    if std::env::var_os("DEEPWORK_DEBUG_FPS").is_some() {
        measure_frames(&ctx.window);
    }
    if let Some((w, h)) = parse_debug_size() {
        ctx.window.set_default_size(w, h);
    }
    let pages_env = std::env::var("DEEPWORK_DEBUG_PAGES").ok();
    let shot_env = std::env::var("DEEPWORK_DEBUG_SHOT").ok();
    let plan = resolve_debug_shot_plan(pages_env.as_deref(), shot_env.as_deref());
    if let Some(first_page) = plan.first().and_then(|t| t.page.as_deref()) {
        ctx.go(first_page);
    } else if let Ok(page) = std::env::var("DEEPWORK_DEBUG_PAGE") {
        ctx.go(&page);
    }
    schedule_debug_open(ctx);
    schedule_debug_scroll(&ctx.window);
    if !plan.is_empty() {
        schedule_debug_shot(ctx, plan);
    }
}

/// Whether this run is for one of the development aids of [`debug_hooks`].
pub fn debug_run() -> bool {
    std::env::vars_os().any(|(name, _)| name.to_string_lossy().starts_with("DEEPWORK_DEBUG_"))
}

fn parse_debug_size() -> Option<(i32, i32)> {
    let raw = std::env::var("DEEPWORK_DEBUG_SIZE").ok()?;
    let (w, h) = raw.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn schedule_debug_open(ctx: &Rc<Ctx>) {
    glib::timeout_add_local_once(
        Duration::from_millis(600),
        with!([ctx], move || {
            open_debug_target(&ctx);
        }),
    );
}

fn open_debug_target(ctx: &Rc<Ctx>) {
    let first = ctx.store.status().and_then(|s| s.blocks.first().cloned());
    match (std::env::var("DEEPWORK_DEBUG_OPEN").as_deref(), first) {
        (Ok("new"), _) => crate::editor::open(ctx, None),
        (Ok("edit"), Some(b)) => crate::editor::open(ctx, Some(&b)),
        (Ok("start"), Some(b)) => crate::dialogs::start(ctx, &b, None),
        (Ok("start-session"), _) => {
            if let Some(s) = ctx.store.status() {
                let idle: Vec<_> = s.blocks.iter().filter(|b| !b.active).cloned().collect();
                if !idle.is_empty() {
                    crate::dialogs::start_session(ctx, &idle);
                }
            }
        }
        (Ok("stop"), Some(b)) => crate::dialogs::confirm_stop(ctx, &b),
        (Ok("unlock"), Some(b)) => crate::dialogs::unlock(ctx, &b),
        (Ok("apps"), _) => open_debug_apps(ctx),
        (Ok("lists"), Some(b)) => {
            crate::dialogs::choose_lists(ctx, b.config.lists.clone(), vec![], |_| {})
        }
        (Ok("limits"), _) => crate::dialogs::blocking_limits(Some(&ctx.window)),
        (Ok("shortcuts"), _) => {
            let prefs = crate::prefs::load_global_shortcut();
            let status = ctx.hotkeys.status();
            let _ = crate::dialogs::present_shortcuts_window(
                Some(ctx.window.upcast_ref()),
                &prefs,
                &status,
            );
        }
        _ => {}
    }
}

fn open_debug_apps(ctx: &Rc<Ctx>) {
    let installed = crate::apps::installed();
    let running = crate::apps::running(&installed);
    log_debug_apps("installed", &installed);
    log_debug_apps("running", &running);

    let chosen: Rc<RefCell<Vec<String>>> = Default::default();
    crate::dialogs::choose_app(
        ctx,
        &installed,
        deepwork_core::model::AppMode::Block,
        vec![],
        vec![],
        move |entry, active| toggle_debug_app_rules(&chosen, entry, active),
    );
}

fn log_debug_apps(kind: &str, apps: &[crate::apps::AppEntry]) {
    let list: Vec<String> = apps
        .iter()
        .map(|a| format!("{} [{}]", a.name, a.detail))
        .collect();
    eprintln!("{kind} apps ({}): {}", list.len(), list.join("; "));
}

fn toggle_debug_app_rules(
    chosen: &RefCell<Vec<String>>,
    entry: &crate::apps::AppEntry,
    active: bool,
) -> Result<Vec<String>, String> {
    let mut list = chosen.borrow_mut();
    if active {
        add_missing_rules(&mut list, &entry.rules);
    } else {
        list.retain(|x| !entry.rules.iter().any(|r| x.eq_ignore_ascii_case(r)));
    }
    Ok(list.clone())
}

fn add_missing_rules(list: &mut Vec<String>, rules: &[String]) {
    for rule in rules {
        if !list.iter().any(|x| x.eq_ignore_ascii_case(rule)) {
            list.push(rule.clone());
        }
    }
}

fn schedule_debug_scroll(window: &adw::ApplicationWindow) {
    let Some(frac) = std::env::var("DEEPWORK_DEBUG_SCROLL")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
    else {
        return;
    };
    glib::timeout_add_local_once(
        Duration::from_millis(1800),
        with!([win = window], move || {
            scroll_mapped_windows(win.upcast_ref(), frac);
        }),
    );
}

fn scroll_mapped_windows(widget: &gtk::Widget, frac: f64) {
    if let Some(sw) = widget.downcast_ref::<gtk::ScrolledWindow>()
        && sw.is_mapped()
    {
        let a = sw.vadjustment();
        a.set_value((a.upper() - a.page_size()) * frac);
    }
    let mut child = widget.first_child();
    while let Some(ch) = child {
        scroll_mapped_windows(&ch, frac);
        child = ch.next_sibling();
    }
}

fn schedule_debug_shot(ctx: &Rc<Ctx>, plan: Vec<DebugShotTarget>) {
    // Headless backends don't tick the frame clock, so animations would never finish.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    schedule_debug_shot_step(ctx.clone(), Rc::new(plan), 0, DEBUG_SHOT_INITIAL_DELAY);
}

fn schedule_debug_shot_step(
    ctx: Rc<Ctx>,
    plan: Rc<Vec<DebugShotTarget>>,
    index: usize,
    delay: Duration,
) {
    let started = Instant::now();
    glib::timeout_add_local_once(delay, move || {
        if try_debug_shot(&ctx, &plan, index, started) == glib::ControlFlow::Continue {
            start_debug_shot_poll(ctx, plan, index, started);
        }
    });
}

fn start_debug_shot_poll(
    ctx: Rc<Ctx>,
    plan: Rc<Vec<DebugShotTarget>>,
    index: usize,
    started: Instant,
) {
    glib::timeout_add_local(DEBUG_SHOT_POLL_INTERVAL, move || {
        try_debug_shot(&ctx, &plan, index, started)
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DebugShotProbe {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) has_node: bool,
    pub(super) has_renderer: bool,
}

impl DebugShotProbe {
    fn is_ready(self) -> bool {
        self.width > 0 && self.height > 0 && self.has_node && self.has_renderer
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DebugShotAction {
    Capture,
    Retry,
    Timeout,
}

pub(super) fn decide_debug_shot(
    probe: DebugShotProbe,
    elapsed: Duration,
    deadline: Duration,
) -> DebugShotAction {
    if probe.is_ready() {
        DebugShotAction::Capture
    } else if elapsed >= deadline {
        DebugShotAction::Timeout
    } else {
        DebugShotAction::Retry
    }
}

fn try_debug_shot(
    ctx: &Rc<Ctx>,
    plan: &Rc<Vec<DebugShotTarget>>,
    index: usize,
    started: Instant,
) -> glib::ControlFlow {
    let win = &ctx.window;
    let shot_win: gtk::Window =
        if std::env::var("DEEPWORK_DEBUG_OPEN").as_deref() == Ok("shortcuts") {
            gtk::Window::toplevels()
                .into_iter()
                .flatten()
                .filter_map(|obj| obj.downcast::<gtk::ShortcutsWindow>().ok())
                .map(Cast::upcast)
                .next()
                .unwrap_or_else(|| win.clone().upcast())
        } else {
            win.clone().upcast()
        };
    let target: gtk::Widget = shot_win.clone().upcast();
    let (w, h) = (target.width(), target.height());
    let node = snapshot_widget(&target, w, h);
    let renderer = shot_win.renderer();
    let probe = DebugShotProbe {
        width: w,
        height: h,
        has_node: node.is_some(),
        has_renderer: renderer.is_some(),
    };
    let elapsed = started.elapsed();

    match decide_debug_shot(probe, elapsed, DEBUG_SHOT_DEADLINE) {
        DebugShotAction::Capture => {
            let shot = &plan[index];
            eprintln!(
                "debug shot: {} {w}x{h} -> {}",
                target.type_().name(),
                shot.path.display()
            );
            if let (Some(node), Some(renderer)) = (node, renderer) {
                save_debug_shot(&renderer, &node, &shot.path);
            }
            let next = index + 1;
            if let Some(next_target) = plan.get(next) {
                if let Some(page) = next_target.page.as_deref() {
                    ctx.go(page);
                }
                win.queue_draw();
                schedule_debug_shot_step(ctx.clone(), plan.clone(), next, DEBUG_SHOT_PAGE_DELAY);
            } else if let Some(app) = win.application() {
                app.quit();
            }
            glib::ControlFlow::Break
        }
        DebugShotAction::Retry => glib::ControlFlow::Continue,
        DebugShotAction::Timeout => {
            eprintln!(
                "debug shot: timed out after {:.2}s ({} {}x{}, node={}, renderer={})",
                elapsed.as_secs_f64(),
                target.type_().name(),
                probe.width,
                probe.height,
                probe.has_node,
                probe.has_renderer,
            );
            std::process::exit(1);
        }
    }
}

fn snapshot_widget(target: &gtk::Widget, width: i32, height: i32) -> Option<gtk::gsk::RenderNode> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let paintable = gtk::WidgetPaintable::new(Some(target));
    let snap = gtk::Snapshot::new();
    paintable.snapshot(&snap, width as f64, height as f64);
    snap.to_node()
}

fn save_debug_shot(renderer: &gtk::gsk::Renderer, node: &gtk::gsk::RenderNode, path: &Path) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let tex = renderer.render_texture(node, None);
    if let Err(e) = tex.save_to_png(path) {
        eprintln!("debug shot: save failed: {e}");
        std::process::exit(1);
    }
}

/// Count frames while redrawing the whole window each one, then report the
/// rate, the average and the longest gap between frames, and the renderer.
fn measure_frames(window: &adw::ApplicationWindow) {
    let first = Cell::new(None::<i64>);
    let last = Cell::new(0i64);
    let frames = Cell::new(0u32);
    let longest = Cell::new(0i64);
    window.add_tick_callback(move |w, clock| {
        let t = clock.frame_time(); // microseconds
        w.queue_draw();
        let Some(start) = first.get() else {
            // Skip the first second: start-up isn't what we measure.
            first.set(Some(t + 1_000_000));
            last.set(t);
            return glib::ControlFlow::Continue;
        };
        if t >= start {
            frames.set(frames.get() + 1);
            longest.set(longest.get().max(t - last.get()));
        }
        last.set(t);
        let elapsed = t - start;
        if elapsed >= 3_000_000 {
            report_fps(w, clock, t, elapsed, frames.get().max(1), longest.get());
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

fn report_fps(
    window: &adw::ApplicationWindow,
    clock: &gtk::gdk::FrameClock,
    frame_time: i64,
    elapsed: i64,
    frames: u32,
    longest_gap: i64,
) {
    let renderer = window
        .renderer()
        .map(|r| r.type_().name().to_string())
        .unwrap_or_default();
    let refresh_hz = match clock.refresh_info(frame_time).0 {
        0 => 0.0,
        interval => 1e6 / interval as f64,
    };
    eprintln!(
        "fps: {:.1} frames/s, gaps {:.1} ms on average, {:.1} ms at most, refresh {:.1} Hz, {renderer}",
        frames as f64 / (elapsed as f64 / 1e6),
        elapsed as f64 / 1e3 / frames as f64,
        longest_gap as f64 / 1e3,
        refresh_hz,
    );
    if let Some(app) = window.application() {
        app.quit();
    }
}
