use std::cell::RefCell;
use std::ptr::{null, null_mut};

use super::*;

thread_local! {
    /// What the pretend driver was asked for.
    static MADE: RefCell<Vec<SwapchainCreateInfo>> = const { RefCell::new(vec![]) };
    static DESTROYED: RefCell<Vec<u64>> = const { RefCell::new(vec![]) };
}

/// The driver's swapchains are numbered from 1001.
unsafe extern "system" fn create(
    _: Object,
    info: *const SwapchainCreateInfo,
    _: Allocator,
    new: *mut u64,
) -> i32 {
    MADE.with_borrow_mut(|made| unsafe {
        if (*info).format < 0 {
            return INITIALIZATION_FAILED;
        }
        made.push(*info);
        *new = 1000 + made.len() as u64;
        SUCCESS
    })
}

unsafe extern "system" fn destroy(_: Object, swapchain: u64, _: Allocator) {
    DESTROYED.with_borrow_mut(|d| d.push(swapchain));
}

unsafe extern "system" fn images(_: Object, _: u64, _: *mut u32, _: *mut u64) -> i32 {
    SUCCESS
}

unsafe extern "system" fn acquire(_: Object, _: u64, _: u64, _: u64, _: u64, _: *mut u32) -> i32 {
    SUCCESS
}

unsafe extern "system" fn present(_: Object, _: *const PresentInfo) -> i32 {
    SUCCESS
}

fn swapchains() -> Swapchains {
    let next = Next {
        create,
        destroy,
        images,
        acquire,
        present,
        release: None,
    };
    Swapchains::new(next, || Extent {
        width: 1920,
        height: 1080,
    })
}

fn wanted(width: u32, height: u32, old_swapchain: u64) -> SwapchainCreateInfo {
    SwapchainCreateInfo {
        kind: 0,
        next: null(),
        flags: 0,
        surface: 7,
        min_image_count: 2,
        format: 44,
        color_space: 0,
        extent: Extent { width, height },
        array_layers: 1,
        usage: 16,
        sharing_mode: 0,
        queue_family_count: 0,
        queue_families: null(),
        pre_transform: 1,
        composite_alpha: 2,
        present_mode: 1,
        clipped: 0,
        old_swapchain,
    }
}

fn ask(s: &mut Swapchains, info: &SwapchainCreateInfo) -> Result<u64, i32> {
    unsafe { s.create(null_mut(), info, null()) }
}

fn drop_handle(s: &mut Swapchains, handle: u64) {
    unsafe { s.destroy(null_mut(), handle, null()) }
}

fn made() -> Vec<(u32, u32)> {
    MADE.with_borrow(|m| {
        m.iter()
            .map(|i| (i.extent.width, i.extent.height))
            .collect()
    })
}

#[test]
fn resizing_a_window_keeps_the_same_buffers() {
    let mut s = swapchains();
    let mut handle = ask(&mut s, &wanted(1000, 700, 0)).unwrap();
    for step in 1..=20 {
        let next = ask(&mut s, &wanted(1000 + step * 40, 700 + step * 15, handle)).unwrap();
        assert_ne!(next, handle);
        assert_eq!(s.real(next), 1001);
        drop_handle(&mut s, handle);
        handle = next;
    }
    // Once, with room for the whole screen.
    assert_eq!(made(), [(2048, 1536)]);
    assert!(DESTROYED.with_borrow(Vec::is_empty));
    drop_handle(&mut s, handle);
    assert_eq!(DESTROYED.take(), [1001]);
    assert!(s.handles.is_empty() && s.real.is_empty());
}

#[test]
fn an_old_handle_works_until_it_is_destroyed() {
    let mut s = swapchains();
    let first = ask(&mut s, &wanted(1000, 700, 0)).unwrap();
    let second = ask(&mut s, &wanted(1100, 700, first)).unwrap();
    // GTK waits for the last picture before it lets go of the old one.
    drop_handle(&mut s, second);
    assert_eq!(s.real(first), 1001);
    assert!(DESTROYED.with_borrow(Vec::is_empty));
    drop_handle(&mut s, first);
    assert_eq!(DESTROYED.take(), [1001]);
    drop_handle(&mut s, first);
    assert!(DESTROYED.take().is_empty());
}

#[test]
fn a_window_that_outgrows_its_buffers_gets_new_ones() {
    let mut s = swapchains();
    let first = ask(&mut s, &wanted(1000, 700, 0)).unwrap();
    let second = ask(&mut s, &wanted(2500, 1400, first)).unwrap();
    assert_eq!(made(), [(2048, 1536), (2560, 1536)]);
    assert_eq!((s.real(first), s.real(second)), (1001, 1002));
    // The driver knows only its own swapchains.
    assert_eq!(MADE.with_borrow(|m| m[1].old_swapchain), 1001);
}

#[test]
fn another_kind_of_buffer_is_not_shared() {
    let mut s = swapchains();
    let first = ask(&mut s, &wanted(1000, 700, 0)).unwrap();
    let deep = SwapchainCreateInfo {
        format: 97,
        ..wanted(1000, 700, first)
    };
    let second = ask(&mut s, &deep).unwrap();
    assert_eq!(s.real(second), 1002);
}

#[test]
fn windows_do_not_share_buffers() {
    let mut s = swapchains();
    let window = ask(&mut s, &wanted(1000, 700, 0)).unwrap();
    let menu = SwapchainCreateInfo {
        surface: 8,
        ..wanted(200, 600, 0)
    };
    let menu = ask(&mut s, &menu).unwrap();
    assert_ne!(s.real(menu), s.real(window));
    // A menu needs no room for the whole screen.
    assert_eq!(made()[1], (512, 1024));
}

#[test]
fn a_failure_reaches_gtk() {
    let mut s = swapchains();
    let bad = SwapchainCreateInfo {
        format: -1,
        ..wanted(1000, 700, 0)
    };
    assert_eq!(ask(&mut s, &bad), Err(INITIALIZATION_FAILED));
    assert!(s.handles.is_empty() && s.real.is_empty());
}
