//! Which of the driver's swapchains stands behind each one that GTK knows.

use std::collections::HashMap;

use crate::api::*;
use crate::load;

/// Sizes are rounded up to this many pixels. A window that is at least this
/// wide and high gets room for the whole screen.
const STEP: u32 = 512;

#[derive(Clone, Copy)]
pub struct Next {
    pub create: CreateSwapchain,
    pub destroy: DestroySwapchain,
    pub images: GetImages,
    pub acquire: AcquireImage,
    pub present: Present,
    pub release: Option<ReleaseImages>,
}

pub struct Swapchains {
    pub next: Next,
    /// The driver's swapchain for each handle that GTK got.
    handles: HashMap<u64, u64>,
    real: HashMap<u64, Real>,
    last_handle: u64,
    screen: fn() -> Extent,
}

struct Real {
    /// As it was made.
    info: SwapchainCreateInfo,
    /// How many handles lead here.
    handles: usize,
}

// SAFETY: the pointers in `info` are never followed after the call that they
// came with.
unsafe impl Send for Swapchains {}

impl Swapchains {
    /// SAFETY: `get_proc` must be the next `vkGetDeviceProcAddr` of `device`.
    pub unsafe fn load(get_proc: GetProcAddr, device: Object) -> Option<Self> {
        let next = unsafe {
            Next {
                create: load(get_proc, device, c"vkCreateSwapchainKHR")?,
                destroy: load(get_proc, device, c"vkDestroySwapchainKHR")?,
                images: load(get_proc, device, c"vkGetSwapchainImagesKHR")?,
                acquire: load(get_proc, device, c"vkAcquireNextImageKHR")?,
                present: load(get_proc, device, c"vkQueuePresentKHR")?,
                release: load(get_proc, device, c"vkReleaseSwapchainImagesEXT"),
            }
        };
        Some(Self::new(next, screen))
    }

    pub fn new(next: Next, screen: fn() -> Extent) -> Self {
        Self {
            next,
            handles: HashMap::new(),
            real: HashMap::new(),
            last_handle: 0,
            screen,
        }
    }

    /// The driver's swapchain behind `handle`.
    pub fn real(&self, handle: u64) -> u64 {
        self.handles.get(&handle).copied().unwrap_or(handle)
    }

    /// SAFETY: as for `vkCreateSwapchainKHR`.
    pub unsafe fn create(
        &mut self,
        device: Object,
        info: &SwapchainCreateInfo,
        allocator: Allocator,
    ) -> Result<u64, i32> {
        let old = self.real(info.old_swapchain);
        if let Some(real) = self.real.get_mut(&old)
            && fits(&real.info, info)
        {
            real.handles += 1;
            return Ok(self.add_handle(old));
        }
        let info = SwapchainCreateInfo {
            old_swapchain: old,
            extent: with_room(info.extent, self.screen),
            ..*info
        };
        let mut new = 0;
        let result = unsafe { (self.next.create)(device, &info, allocator, &mut new) };
        if result != SUCCESS {
            return Err(result);
        }
        self.real.insert(new, Real { info, handles: 1 });
        Ok(self.add_handle(new))
    }

    fn add_handle(&mut self, real: u64) -> u64 {
        self.last_handle += 1;
        self.handles.insert(self.last_handle, real);
        self.last_handle
    }

    /// SAFETY: as for `vkDestroySwapchainKHR`.
    pub unsafe fn destroy(&mut self, device: Object, handle: u64, allocator: Allocator) {
        let Some(id) = self.handles.remove(&handle) else {
            return;
        };
        if let Some(real) = self.real.get_mut(&id) {
            real.handles -= 1;
            if real.handles == 0 {
                self.real.remove(&id);
                unsafe { (self.next.destroy)(device, id, allocator) };
            }
        }
    }
}

/// Whether `wanted` can go on with a swapchain made as `made`.
fn fits(made: &SwapchainCreateInfo, wanted: &SwapchainCreateInfo) -> bool {
    let rest = |i: &SwapchainCreateInfo| {
        (
            (
                i.flags,
                i.surface,
                i.min_image_count,
                i.format,
                i.color_space,
            ),
            (i.array_layers, i.usage, i.sharing_mode, i.pre_transform),
            (i.composite_alpha, i.present_mode, i.clipped),
        )
    };
    rest(made) == rest(wanted)
        && wanted.extent.width <= made.extent.width
        && wanted.extent.height <= made.extent.height
}

fn with_room(wanted: Extent, screen: fn() -> Extent) -> Extent {
    let least = if wanted.width < STEP || wanted.height < STEP {
        wanted
    } else {
        screen()
    };
    Extent {
        width: wanted.width.max(least.width).next_multiple_of(STEP),
        height: wanted.height.max(least.height).next_multiple_of(STEP),
    }
}

#[cfg(windows)]
fn screen() -> Extent {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: no preconditions.
    let size = |metric| unsafe { GetSystemMetrics(metric) }.max(0) as u32;
    Extent {
        width: size(SM_CXSCREEN),
        height: size(SM_CYSCREEN),
    }
}

#[cfg(not(windows))]
fn screen() -> Extent {
    Extent {
        width: 0,
        height: 0,
    }
}

#[cfg(test)]
mod tests;
