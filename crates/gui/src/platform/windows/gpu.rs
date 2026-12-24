//! Drawing with the graphics chip on Windows on ARM.
//!
//! GTK draws with the processor on Windows unless Direct Composition is on,
//! which is too slow for smooth scrolling on ARM. With it, GTK can use Vulkan.
//! Qualcomm's own Vulkan driver only offers opaque windows: the shadow around
//! windows and menus would be black. Windows on ARM comes with a second driver
//! for the same chip that can do it, Microsoft's Vulkan on Direct3D 12 ("dzn",
//! in the Direct3D mapping layers).

mod warm_up;

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::prelude::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};

/// If that driver is missing, GTK falls back to the processor, still with
/// Direct Composition. Without the second line it would try OpenGL first,
/// which has the same black shadow.
const SETTINGS: [(&str, &str); 4] = [
    ("GDK_DEBUG", "dcomp"),
    ("GDK_DISABLE", "gl"),
    ("GSK_RENDERER", "vulkan"),
    ("VK_LOADER_DRIVERS_SELECT", "*dzn*"),
];

/// Our own layer between GTK and the driver (`crates/vulkan-layer`). Without
/// it, windows flicker while they are resized. The app works if it's missing.
const LAYER: &str = "VK_LAYER_DEEPWORK_window_buffers";
const LAYER_SETTINGS: [&str; 2] = ["VK_INSTANCE_LAYERS", "VK_LAYER_PATH"];

static ON: AtomicBool = AtomicBool::new(false);

/// Choose how GTK draws. Call this before GTK starts. Leaves everything as it
/// is on a computer without a graphics chip (a virtual machine) or if one of
/// the settings was made outside the app.
pub fn turn_on() {
    let chosen = |(name, _): &(&str, &str)| std::env::var_os(name).is_some();
    if SETTINGS.iter().any(chosen) || !has_graphics_chip() {
        return;
    }
    for (name, value) in SETTINGS {
        // SAFETY: always safe on Windows.
        unsafe { std::env::set_var(name, value) };
    }
    ON.store(true, Ordering::Relaxed);
    let program = std::env::current_exe().unwrap_or_default();
    if let Some(values) = program.parent().and_then(layer_settings) {
        for (name, value) in LAYER_SETTINGS.iter().zip(values) {
            // SAFETY: always safe on Windows.
            unsafe { std::env::set_var(name, value) };
        }
    }
}

/// The values for [`LAYER_SETTINGS`], if the layer is installed.
fn layer_settings(app: &Path) -> Option<[OsString; 2]> {
    let folder = app.join("vulkan");
    folder
        .join("deepwork-layer.json")
        .is_file()
        .then(|| [LAYER.into(), folder.into()])
}

/// Put `content` into a window so that the graphics driver gets its slow
/// first-time work done early.
pub fn warmed_up(content: &impl IsA<gtk::Widget>) -> gtk::Widget {
    if ON.load(Ordering::Relaxed) {
        warm_up::add_to(content)
    } else {
        content.clone().upcast()
    }
}

/// Keep the settings from a program that the app starts.
pub fn keep_from(command: &mut Command) {
    if ON.load(Ordering::Relaxed) {
        remove_settings(command);
    }
}

fn remove_settings(command: &mut Command) {
    for name in SETTINGS.iter().map(|(name, _)| name).chain(&LAYER_SETTINGS) {
        command.env_remove(name);
    }
}

fn has_graphics_chip() -> bool {
    // SAFETY: plain COM calls on objects that live until the end.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return false;
        };
        (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .filter_map(|adapter| adapter.GetDesc1().ok())
            .any(|desc| desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
    }
}

#[cfg(test)]
mod tests;
