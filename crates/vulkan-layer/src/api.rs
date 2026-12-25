//! The few parts of the Vulkan interface that the layer needs, from
//! `vulkan_core.h` and `vk_layer.h`.

use std::ffi::{c_char, c_void};

pub type Object = *mut c_void;
pub type Address = *mut c_void;
pub type Allocator = *const c_void;

pub const SUCCESS: i32 = 0;
pub const INITIALIZATION_FAILED: i32 = -3;
pub const LOADER_INSTANCE_CREATE_INFO: i32 = 47;
pub const LOADER_DEVICE_CREATE_INFO: i32 = 48;
pub const LAYER_LINK_INFO: i32 = 0;

pub type GetProcAddr = unsafe extern "system" fn(Object, *const c_char) -> Address;
pub type DestroyObject = unsafe extern "system" fn(Object, Allocator);
pub type CreateInstance = unsafe extern "system" fn(*const c_void, Allocator, *mut Object) -> i32;
pub type CreateWindowSurface =
    unsafe extern "system" fn(Object, *const WindowSurfaceCreateInfo, Allocator, *mut u64) -> i32;
pub type CreateDevice =
    unsafe extern "system" fn(Object, *const c_void, Allocator, *mut Object) -> i32;
pub type CreateSwapchain =
    unsafe extern "system" fn(Object, *const SwapchainCreateInfo, Allocator, *mut u64) -> i32;
pub type DestroySwapchain = unsafe extern "system" fn(Object, u64, Allocator);
pub type GetImages = unsafe extern "system" fn(Object, u64, *mut u32, *mut u64) -> i32;
pub type AcquireImage = unsafe extern "system" fn(Object, u64, u64, u64, u64, *mut u32) -> i32;
pub type Present = unsafe extern "system" fn(Object, *const PresentInfo) -> i32;
pub type ReleaseImages = unsafe extern "system" fn(Object, *const ReleaseInfo) -> i32;

#[repr(C)]
pub struct NegotiateLayerInterface {
    pub kind: i32,
    pub next: *mut c_void,
    pub version: u32,
    pub get_instance_proc_addr: Option<GetProcAddr>,
    pub get_device_proc_addr: Option<GetProcAddr>,
    pub get_physical_device_proc_addr: Address,
}

/// `VkLayerInstanceCreateInfo` and `VkLayerDeviceCreateInfo`.
#[repr(C)]
pub struct LayerCreateInfo {
    pub kind: i32,
    pub next: *mut LayerCreateInfo,
    pub function: i32,
    pub link: *const LayerLink,
}

/// `VkLayerInstanceLink` and `VkLayerDeviceLink`.
#[repr(C)]
pub struct LayerLink {
    pub next: *const LayerLink,
    pub get_instance_proc_addr: GetProcAddr,
    /// Of a device only.
    pub get_device_proc_addr: Option<GetProcAddr>,
}

/// `VkWin32SurfaceCreateInfoKHR`.
#[repr(C)]
pub struct WindowSurfaceCreateInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub flags: u32,
    pub program: *mut c_void,
    pub window: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SwapchainCreateInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub flags: u32,
    pub surface: u64,
    pub min_image_count: u32,
    pub format: i32,
    pub color_space: i32,
    pub extent: Extent,
    pub array_layers: u32,
    pub usage: u32,
    pub sharing_mode: i32,
    pub queue_family_count: u32,
    pub queue_families: *const u32,
    pub pre_transform: u32,
    pub composite_alpha: u32,
    pub present_mode: i32,
    pub clipped: u32,
    pub old_swapchain: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PresentInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub wait_count: u32,
    pub waits: *const u64,
    pub swapchain_count: u32,
    pub swapchains: *const u64,
    pub image_indices: *const u32,
    pub results: *mut i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReleaseInfo {
    pub kind: i32,
    pub next: *const c_void,
    pub swapchain: u64,
    pub count: u32,
    pub indices: *const u32,
}
