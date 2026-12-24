//! A small Vulkan layer that stops windows from flickering while they are
//! resized on Windows on ARM.
//!
//! GTK replaces a window's swapchain (the buffers it draws into) at every
//! step of a resize. Microsoft's Vulkan on Direct3D 12 driver shows the new
//! one at once, before anything is drawn, and the window blinks. This layer
//! sits between GTK and the driver. It makes swapchains larger than asked
//! for, and answers the next request with the same one as long as the window
//! fits. GTK draws into the top left corner; Windows cuts off the rest.

mod api;
mod swapchains;

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex, MutexGuard};

use api::*;
use swapchains::Swapchains;

/// The next layer or driver, by the dispatch table that a Vulkan object
/// begins with. A device and its queues share theirs.
static INSTANCES: LazyLock<Mutex<HashMap<usize, Instance>>> = LazyLock::new(Default::default);
static DEVICES: LazyLock<Mutex<HashMap<usize, Device>>> = LazyLock::new(Default::default);

struct Instance {
    get_proc: GetProcAddr,
    destroy: DestroyObject,
}

struct Device {
    get_proc: GetProcAddr,
    destroy: DestroyObject,
    swapchains: Option<Swapchains>,
}

fn lock<T>(map: &Mutex<T>) -> MutexGuard<'_, T> {
    map.lock().unwrap_or_else(|e| e.into_inner())
}

/// SAFETY: `object` must be a live instance, device or queue.
unsafe fn key(object: Object) -> usize {
    unsafe { *object.cast::<usize>() }
}

/// SAFETY: `name` must be a function of type `F`.
unsafe fn load<F: Copy>(get_proc: GetProcAddr, object: Object, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    let found = unsafe { get_proc(object, name.as_ptr()) };
    (!found.is_null()).then(|| unsafe { std::mem::transmute_copy(&found) })
}

/// The Vulkan loader finds the layer through this function.
///
/// # Safety
///
/// `info` must point to a valid structure.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn vkNegotiateLoaderLayerInterfaceVersion(
    info: *mut NegotiateLayerInterface,
) -> i32 {
    let info = unsafe { &mut *info };
    info.version = info.version.min(2);
    info.get_instance_proc_addr = Some(get_instance_proc_addr);
    info.get_device_proc_addr = Some(get_device_proc_addr);
    info.get_physical_device_proc_addr = null_mut();
    SUCCESS
}

unsafe extern "system" fn get_instance_proc_addr(instance: Object, name: *const c_char) -> Address {
    let ours = match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"vkGetInstanceProcAddr" => get_instance_proc_addr as Address,
        b"vkCreateInstance" => create_instance as Address,
        b"vkDestroyInstance" => destroy_instance as Address,
        b"vkCreateDevice" => create_device as Address,
        name => device_function(name),
    };
    if !ours.is_null() || instance.is_null() {
        return ours;
    }
    let next = lock(&INSTANCES)
        .get(&unsafe { key(instance) })
        .map(|i| i.get_proc);
    next.map_or(null_mut(), |next| unsafe { next(instance, name) })
}

unsafe extern "system" fn get_device_proc_addr(device: Object, name: *const c_char) -> Address {
    let next = lock(&DEVICES)
        .get(&unsafe { key(device) })
        .map(|d| (d.get_proc, d.swapchains.is_some()));
    let Some((next, swapchains)) = next else {
        return null_mut();
    };
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    let ours = device_function(bytes);
    let always = matches!(bytes, b"vkGetDeviceProcAddr" | b"vkDestroyDevice");
    if ours.is_null() || !(swapchains || always) {
        return unsafe { next(device, name) };
    }
    ours
}

fn device_function(name: &[u8]) -> Address {
    match name {
        b"vkGetDeviceProcAddr" => get_device_proc_addr as Address,
        b"vkDestroyDevice" => destroy_device as Address,
        b"vkCreateSwapchainKHR" => create_swapchain as Address,
        b"vkDestroySwapchainKHR" => destroy_swapchain as Address,
        b"vkGetSwapchainImagesKHR" => get_swapchain_images as Address,
        b"vkAcquireNextImageKHR" => acquire_next_image as Address,
        b"vkQueuePresentKHR" => queue_present as Address,
        b"vkReleaseSwapchainImagesEXT" | b"vkReleaseSwapchainImagesKHR" => {
            release_swapchain_images as Address
        }
        _ => null_mut(),
    }
}

unsafe extern "system" fn create_instance(
    info: *const c_void,
    allocator: Allocator,
    instance: *mut Object,
) -> i32 {
    unsafe {
        let Some(link) = take_link(info, LOADER_INSTANCE_CREATE_INFO) else {
            return INITIALIZATION_FAILED;
        };
        let get_proc = (*link).get_instance_proc_addr;
        let Some(create) = load::<CreateInstance>(get_proc, null_mut(), c"vkCreateInstance") else {
            return INITIALIZATION_FAILED;
        };
        let result = create(info, allocator, instance);
        if result == SUCCESS
            && let Some(destroy) = load(get_proc, *instance, c"vkDestroyInstance")
        {
            lock(&INSTANCES).insert(key(*instance), Instance { get_proc, destroy });
        }
        result
    }
}

unsafe extern "system" fn destroy_instance(instance: Object, allocator: Allocator) {
    if instance.is_null() {
        return;
    }
    let next = lock(&INSTANCES).remove(&unsafe { key(instance) });
    if let Some(next) = next {
        unsafe { (next.destroy)(instance, allocator) };
    }
}

unsafe extern "system" fn create_device(
    physical: Object,
    info: *const c_void,
    allocator: Allocator,
    device: *mut Object,
) -> i32 {
    unsafe {
        let Some(link) = take_link(info, LOADER_DEVICE_CREATE_INFO) else {
            return INITIALIZATION_FAILED;
        };
        let link = &*link;
        let instance = lock(&INSTANCES).get(&key(physical)).map(|i| i.get_proc);
        let (Some(get_proc), Some(_)) = (link.get_device_proc_addr, instance) else {
            return INITIALIZATION_FAILED;
        };
        let Some(create) =
            load::<CreateDevice>(link.get_instance_proc_addr, null_mut(), c"vkCreateDevice")
        else {
            return INITIALIZATION_FAILED;
        };
        let result = create(physical, info, allocator, device);
        if result == SUCCESS
            && let Some(destroy) = load(get_proc, *device, c"vkDestroyDevice")
        {
            let swapchains = Swapchains::load(get_proc, *device);
            let next = Device {
                get_proc,
                destroy,
                swapchains,
            };
            lock(&DEVICES).insert(key(*device), next);
        }
        result
    }
}

/// Finds the loader's entry about the next layer or driver, and moves it on
/// by one, as each layer has to.
unsafe fn take_link(info: *const c_void, kind: i32) -> Option<*const LayerLink> {
    unsafe {
        let mut at = (*info.cast::<LayerCreateInfo>()).next;
        while !at.is_null() {
            if (*at).kind == kind && (*at).function == LAYER_LINK_INFO {
                let link = (*at).link;
                (*at).link = (*link).next;
                return Some(link);
            }
            at = (*at).next;
        }
        None
    }
}

unsafe extern "system" fn destroy_device(device: Object, allocator: Allocator) {
    if device.is_null() {
        return;
    }
    let next = lock(&DEVICES).remove(&unsafe { key(device) });
    if let Some(next) = next {
        unsafe { (next.destroy)(device, allocator) };
    }
}

/// Runs `f` with the swapchains of the device that `object` belongs to.
unsafe fn with<R>(object: Object, f: impl FnOnce(&mut Swapchains) -> R) -> Option<R> {
    let mut devices = lock(&DEVICES);
    let device = devices.get_mut(&unsafe { key(object) })?;
    device.swapchains.as_mut().map(f)
}

unsafe extern "system" fn create_swapchain(
    device: Object,
    info: *const SwapchainCreateInfo,
    allocator: Allocator,
    swapchain: *mut u64,
) -> i32 {
    unsafe {
        let made = with(device, |s| s.create(device, &*info, allocator));
        match made.unwrap_or(Err(INITIALIZATION_FAILED)) {
            Ok(handle) => {
                *swapchain = handle;
                SUCCESS
            }
            Err(error) => error,
        }
    }
}

unsafe extern "system" fn destroy_swapchain(device: Object, swapchain: u64, allocator: Allocator) {
    unsafe { with(device, |s| s.destroy(device, swapchain, allocator)) };
}

unsafe extern "system" fn get_swapchain_images(
    device: Object,
    swapchain: u64,
    count: *mut u32,
    images: *mut u64,
) -> i32 {
    unsafe {
        let next = with(device, |s| (s.next.images, s.real(swapchain)));
        next.map_or(INITIALIZATION_FAILED, |(images_of, real)| {
            images_of(device, real, count, images)
        })
    }
}

unsafe extern "system" fn acquire_next_image(
    device: Object,
    swapchain: u64,
    timeout: u64,
    semaphore: u64,
    fence: u64,
    index: *mut u32,
) -> i32 {
    unsafe {
        // Not while locked: this can wait for the screen.
        let next = with(device, |s| (s.next.acquire, s.real(swapchain)));
        next.map_or(INITIALIZATION_FAILED, |(acquire, real)| {
            acquire(device, real, timeout, semaphore, fence, index)
        })
    }
}

unsafe extern "system" fn queue_present(queue: Object, info: *const PresentInfo) -> i32 {
    unsafe {
        let info = &*info;
        let handles: &[u64] = match info.swapchain_count {
            0 => &[],
            n => std::slice::from_raw_parts(info.swapchains, n as usize),
        };
        let next = with(queue, |s| {
            let real: Vec<u64> = handles.iter().map(|&h| s.real(h)).collect();
            (s.next.present, real)
        });
        next.map_or(INITIALIZATION_FAILED, |(present, real)| {
            let swapchains = real.as_ptr();
            present(
                queue,
                &PresentInfo {
                    swapchains,
                    ..*info
                },
            )
        })
    }
}

unsafe extern "system" fn release_swapchain_images(
    device: Object,
    info: *const ReleaseInfo,
) -> i32 {
    unsafe {
        let info = &*info;
        let next = with(device, |s| (s.next.release, s.real(info.swapchain)));
        match next {
            Some((Some(release), swapchain)) => {
                release(device, &ReleaseInfo { swapchain, ..*info })
            }
            _ => INITIALIZATION_FAILED,
        }
    }
}
