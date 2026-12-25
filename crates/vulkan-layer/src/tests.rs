use std::ptr::null;

use super::*;

const SURFACE: u64 = 7;

unsafe extern "system" fn no_functions(_: Object, _: *const c_char) -> Address {
    null_mut()
}

unsafe extern "system" fn destroy(_: Object, _: Allocator) {}

unsafe extern "system" fn driver_surface(
    _: Object,
    _: *const WindowSurfaceCreateInfo,
    _: Allocator,
    surface: *mut u64,
) -> i32 {
    unsafe { *surface = SURFACE };
    SUCCESS
}

/// An instance of a pretend driver, which begins with its own address.
fn instance(create_window_surface: Option<CreateWindowSurface>) -> Object {
    let object = Box::leak(Box::new(0usize));
    *object = &raw const *object as usize;
    let object: Object = (&raw mut *object).cast();
    let next = Instance {
        get_proc: no_functions,
        destroy,
        create_window_surface,
    };
    lock(&INSTANCES).insert(unsafe { key(object) }, next);
    object
}

fn surface_function(instance: Object) -> Address {
    unsafe { get_instance_proc_addr(instance, CREATE_WINDOW_SURFACE.as_ptr()) }
}

fn surface_info(window: *mut c_void) -> WindowSurfaceCreateInfo {
    WindowSurfaceCreateInfo {
        kind: 0,
        next: null(),
        flags: 0,
        program: null_mut(),
        window,
    }
}

#[test]
fn window_surfaces_come_from_the_driver() {
    let instance = instance(Some(driver_surface));
    assert_eq!(surface_function(instance), create_window_surface as Address);
    let mut surface = 0;
    let info = surface_info(null_mut());
    let result = unsafe { create_window_surface(instance, &info, null(), &mut surface) };
    assert_eq!((result, surface), (SUCCESS, SURFACE));
}

#[test]
fn a_driver_without_window_surfaces_stays_without() {
    assert!(surface_function(instance(None)).is_null());
}

#[cfg(windows)]
#[test]
fn helper_windows_become_tool_windows() {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GWL_EXSTYLE, GetWindowLongPtrW, WINDOW_EX_STYLE,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{PCWSTR, w};

    let instance = instance(Some(driver_surface));
    unsafe {
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let info = surface_info(window.0);
        create_window_surface(instance, &info, null(), &mut 0);
        let style = WINDOW_EX_STYLE(GetWindowLongPtrW(window, GWL_EXSTYLE) as u32);
        DestroyWindow(window).unwrap();
        assert!(style.contains(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE));
    }
}
