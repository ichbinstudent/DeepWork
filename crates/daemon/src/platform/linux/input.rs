//! Root-readable Linux kernel input activity monitor (`/dev/input/event*`).
//!
//! Tracks real keyboard and pointer events directly from Linux evdev devices
//! using `CLOCK_MONOTONIC` timestamps instead of trusting unprivileged
//! `systemd-logind` `IdleHint`/`LockedHint` properties. When no trusted input
//! devices are available (e.g. containers, unprivileged runs, or all devices
//! unplugged), [`InputMonitor::activity`] returns `None` so usage metering
//! fails closed as active.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::mem::{MaybeUninit, size_of};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::super::UserActivity;
use super::monotonic_micros;

/// Default directory containing Linux evdev character devices.
const DEFAULT_INPUT_DIR: &str = "/dev/input";
/// Default sysfs root used to detect virtual `uinput` devices.
const DEFAULT_SYSFS_INPUT_DIR: &str = "/sys/class/input";
/// Sysfs canonical prefix for virtual `uinput` devices (distinct from
/// Bluetooth `uhid` devices under `/sys/devices/virtual/misc/uhid/`).
const VIRTUAL_UINPUT_PREFIX: &str = "/sys/devices/virtual/input/";
/// Periodic rescan interval to catch hot-plugged devices or delayed udev
/// permission changes even if `inotify` is unavailable.
const RESCAN_INTERVAL: Duration = Duration::from_secs(5);
/// Maximum `epoll_wait` timeout in milliseconds.
const EPOLL_TIMEOUT_MS: i32 = 5_000;

/// Linux input event types (`<linux/input-event-codes.h>`).
pub(super) const EV_KEY: u16 = 0x01;
pub(super) const EV_REL: u16 = 0x02;
pub(super) const EV_ABS: u16 = 0x03;

/// Linux input bus type for virtual devices (`<linux/input.h>`).
pub(super) const BUS_VIRTUAL: u16 = 0x06;

/// Standard keyboard and pointer event codes (`<linux/input-event-codes.h>`).
pub(super) const KEY_ESC: usize = 1;
pub(super) const KEY_SPACE: usize = 57;
pub(super) const BTN_LEFT: usize = 0x110;
pub(super) const BTN_TOUCH: usize = 0x14a;

pub(super) const REL_X: usize = 0x00;
pub(super) const REL_Y: usize = 0x01;
pub(super) const REL_HWHEEL: usize = 0x06;
pub(super) const REL_WHEEL: usize = 0x08;

pub(super) const ABS_X: usize = 0x00;
pub(super) const ABS_Y: usize = 0x01;
pub(super) const ABS_MT_POSITION_X: usize = 0x35;
pub(super) const ABS_MT_POSITION_Y: usize = 0x36;

/// Size of capability bitmasks queried via `EVIOCGBIT`.
pub(super) const EV_BITS_LEN: usize = 8;
pub(super) const KEY_BITS_LEN: usize = 96; // covers up to KEY_MAX (0x2ff)
pub(super) const REL_BITS_LEN: usize = 4;
pub(super) const ABS_BITS_LEN: usize = 8; // covers up to ABS_MAX (0x3f)

/// `struct input_event` from `<linux/input.h>`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct InputEvent {
    pub(super) time: libc::timeval,
    pub(super) type_: u16,
    pub(super) code: u16,
    pub(super) value: i32,
}

/// `struct input_id` from `<linux/input.h>`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// Compute a Linux `_IOC(_IOC_READ, ty, nr, size)` ioctl request number.
const fn ioc_read(ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    const IOC_NRSHIFT: u32 = 0;
    const IOC_TYPESHIFT: u32 = 8;
    const IOC_SIZESHIFT: u32 = 16;
    const IOC_DIRSHIFT: u32 = 30;
    const IOC_READ: u32 = 2;
    ((IOC_READ << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)) as libc::Ioctl
}

const EVIOCGID: libc::Ioctl = ioc_read(b'E', 0x02, size_of::<InputId>());

const fn eviocgbit(ev: u8, len: usize) -> libc::Ioctl {
    ioc_read(b'E', 0x20 + ev, len)
}

/// Shared atomic state updated by the background `epoll` thread and read
/// lock-free on every daemon enforcement tick.
struct SharedInputState {
    last_input_mono_usec: AtomicU64,
    watched_devices: AtomicUsize,
    shutdown: AtomicBool,
}

/// Background monitor for root-readable `/dev/input/event*` devices.
pub(super) struct InputMonitor {
    shared: Arc<SharedInputState>,
    wake_fd: Option<OwnedFd>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    live_workers: Arc<AtomicUsize>,
    #[cfg(test)]
    test_inject_tx: Option<std::sync::mpsc::Sender<OwnedFd>>,
}

impl InputMonitor {
    /// Start monitoring `/dev/input/event*` for real keyboard and pointer input.
    ///
    /// Performs an initial synchronous scan so [`Self::has_devices`] and
    /// [`Self::activity`] reflect available hardware immediately at startup.
    pub(super) fn new() -> Self {
        Self::with_dirs(
            PathBuf::from(DEFAULT_INPUT_DIR),
            PathBuf::from(DEFAULT_SYSFS_INPUT_DIR),
        )
    }

    pub(super) fn with_dirs(input_dir: PathBuf, sysfs_input_dir: PathBuf) -> Self {
        let shared = Arc::new(SharedInputState {
            last_input_mono_usec: AtomicU64::new(monotonic_micros()),
            watched_devices: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });

        let Some((epoll_fd, wake_fd, wake_dup)) = create_epoll_and_wake() else {
            return Self::disabled(shared);
        };

        let mut watcher = DeviceWatcher::new(
            epoll_fd,
            wake_dup,
            input_dir,
            sysfs_input_dir,
            Arc::clone(&shared),
        );
        // Perform the initial scan synchronously so startup capabilities and
        // the first tick immediately know whether trusted devices are present.
        watcher.rescan();

        Self::spawn_worker(shared, wake_fd, watcher, None)
    }

    #[cfg(test)]
    pub(super) fn with_test_fds(initial_fds: Vec<OwnedFd>) -> Self {
        let shared = Arc::new(SharedInputState {
            last_input_mono_usec: AtomicU64::new(monotonic_micros()),
            watched_devices: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });

        let (epoll_fd, wake_fd, wake_dup) =
            create_epoll_and_wake().expect("epoll/eventfd must succeed on Linux");
        let (tx, rx) = std::sync::mpsc::channel();

        let mut watcher = DeviceWatcher::new_synthetic(epoll_fd, wake_dup, Arc::clone(&shared), rx);
        for fd in initial_fds {
            watcher.add_synthetic_fd(fd);
        }

        Self::spawn_worker(shared, wake_fd, watcher, Some(tx))
    }

    fn disabled(shared: Arc<SharedInputState>) -> Self {
        Self {
            shared,
            wake_fd: None,
            worker: None,
            #[cfg(test)]
            live_workers: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            test_inject_tx: None,
        }
    }

    fn spawn_worker(
        shared: Arc<SharedInputState>,
        wake_fd: OwnedFd,
        mut watcher: DeviceWatcher,
        #[cfg(test)] test_inject_tx: Option<std::sync::mpsc::Sender<OwnedFd>>,
        #[cfg(not(test))] _test_inject_tx: Option<()>,
    ) -> Self {
        #[cfg(test)]
        let live_workers = Arc::new(AtomicUsize::new(1));
        #[cfg(test)]
        let worker_live = Arc::clone(&live_workers);

        let worker = std::thread::Builder::new()
            .name("deepwork-input-monitor".into())
            .spawn(move || {
                #[cfg(test)]
                struct LiveGuard(Arc<AtomicUsize>);
                #[cfg(test)]
                impl Drop for LiveGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                #[cfg(test)]
                let _guard = LiveGuard(worker_live);

                watcher.run();
            })
            .ok();

        #[cfg(test)]
        if worker.is_none() {
            live_workers.store(0, Ordering::SeqCst);
        }

        Self {
            shared,
            wake_fd: Some(wake_fd),
            worker,
            #[cfg(test)]
            live_workers,
            #[cfg(test)]
            test_inject_tx,
        }
    }

    /// Whether at least one trusted kernel input device is currently monitored.
    pub(super) fn has_devices(&self) -> bool {
        self.shared.watched_devices.load(Ordering::Acquire) > 0
    }

    /// Current user activity derived solely from trusted kernel input timestamps.
    ///
    /// Returns `None` when no trusted input devices are monitored, causing the
    /// daemon to fail closed as active for daily usage metering.
    pub(super) fn activity(&self) -> Option<UserActivity> {
        self.activity_at(monotonic_micros())
    }

    pub(super) fn activity_at(&self, now_mono_usec: u64) -> Option<UserActivity> {
        if self.shared.watched_devices.load(Ordering::Acquire) == 0 {
            return None;
        }
        let last = self.shared.last_input_mono_usec.load(Ordering::Acquire);
        let idle = Duration::from_micros(now_mono_usec.saturating_sub(last));
        Some(UserActivity {
            locked: false,
            idle_for: Some(idle),
        })
    }

    #[cfg(test)]
    pub(super) fn last_input_mono_usec_for_test(&self) -> u64 {
        self.shared.last_input_mono_usec.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn set_last_input_mono_usec_for_test(&self, usec: u64) {
        self.shared
            .last_input_mono_usec
            .store(usec, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn wake_for_test(&self) {
        if let Some(ref fd) = self.wake_fd {
            signal_eventfd(fd.as_raw_fd());
        }
    }

    #[cfg(test)]
    pub(super) fn live_workers(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.live_workers)
    }

    #[cfg(test)]
    pub(super) fn inject_fd_for_test(&self, fd: OwnedFd) {
        if let Some(ref tx) = self.test_inject_tx {
            let _ = tx.send(fd);
            self.wake_for_test();
        }
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        if let Some(ref wake) = self.wake_fd {
            signal_eventfd(wake.as_raw_fd());
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn create_epoll_and_wake() -> Option<(OwnedFd, OwnedFd, OwnedFd)> {
    // SAFETY: epoll_create1 with EPOLL_CLOEXEC takes no pointers.
    let ep_raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
    if ep_raw < 0 {
        return None;
    }
    // SAFETY: ep_raw is a valid newly created file descriptor.
    let epoll_fd = unsafe { OwnedFd::from_raw_fd(ep_raw) };

    // SAFETY: eventfd with EFD_NONBLOCK | EFD_CLOEXEC takes no pointers.
    let wake_raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if wake_raw < 0 {
        return None;
    }
    // SAFETY: wake_raw is a valid newly created file descriptor.
    let wake_fd = unsafe { OwnedFd::from_raw_fd(wake_raw) };
    let wake_dup = wake_fd.try_clone().ok()?;

    if !epoll_add(epoll_fd.as_raw_fd(), wake_dup.as_raw_fd()) {
        return None;
    }

    Some((epoll_fd, wake_fd, wake_dup))
}

fn signal_eventfd(fd: RawFd) {
    let val: u64 = 1;
    // SAFETY: writing an 8-byte u64 to an eventfd is well-defined.
    let _ = unsafe {
        libc::write(
            fd,
            (&val as *const u64).cast::<libc::c_void>(),
            size_of::<u64>(),
        )
    };
}

fn drain_eventfd(fd: RawFd) {
    let mut val: u64 = 0;
    loop {
        // SAFETY: reading an 8-byte u64 from a non-blocking eventfd.
        let n = unsafe {
            libc::read(
                fd,
                (&mut val as *mut u64).cast::<libc::c_void>(),
                size_of::<u64>(),
            )
        };
        if n <= 0 {
            break;
        }
    }
}

fn epoll_add(epoll_fd: RawFd, fd: RawFd) -> bool {
    let mut ev = libc::epoll_event {
        events: (libc::EPOLLIN | libc::EPOLLRDHUP | libc::EPOLLERR | libc::EPOLLHUP) as u32,
        u64: fd as u64,
    };
    // SAFETY: epoll_fd and fd are valid file descriptors and ev is initialized.
    unsafe { libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_ADD, fd, &mut ev) == 0 }
}

fn epoll_del(epoll_fd: RawFd, fd: RawFd) {
    // SAFETY: EPOLL_CTL_DEL ignores the event pointer on Linux >= 2.6.9,
    // pass a stack-initialized dummy struct to avoid null pointers.
    let mut dummy = libc::epoll_event { events: 0, u64: 0 };
    unsafe {
        libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_DEL, fd, &mut dummy);
    }
}

struct WatchedDevice {
    _fd: OwnedFd,
    path: Option<PathBuf>,
    dev_ino: Option<(libc::dev_t, libc::ino_t)>,
}

struct DeviceWatcher {
    epoll_fd: OwnedFd,
    wake_fd: OwnedFd,
    inotify_fd: Option<OwnedFd>,
    inotify_wd: libc::c_int,
    input_dir: PathBuf,
    sysfs_input_dir: PathBuf,
    synthetic: bool,
    #[cfg(test)]
    test_inject_rx: Option<std::sync::mpsc::Receiver<OwnedFd>>,
    devices: HashMap<RawFd, WatchedDevice>,
    shared: Arc<SharedInputState>,
}

impl DeviceWatcher {
    fn new(
        epoll_fd: OwnedFd,
        wake_fd: OwnedFd,
        input_dir: PathBuf,
        sysfs_input_dir: PathBuf,
        shared: Arc<SharedInputState>,
    ) -> Self {
        let mut watcher = Self {
            epoll_fd,
            wake_fd,
            inotify_fd: None,
            inotify_wd: -1,
            input_dir,
            sysfs_input_dir,
            synthetic: false,
            #[cfg(test)]
            test_inject_rx: None,
            devices: HashMap::new(),
            shared,
        };
        watcher.ensure_inotify_watch();
        watcher
    }

    #[cfg(test)]
    fn new_synthetic(
        epoll_fd: OwnedFd,
        wake_fd: OwnedFd,
        shared: Arc<SharedInputState>,
        rx: std::sync::mpsc::Receiver<OwnedFd>,
    ) -> Self {
        Self {
            epoll_fd,
            wake_fd,
            inotify_fd: None,
            inotify_wd: -1,
            input_dir: PathBuf::new(),
            sysfs_input_dir: PathBuf::new(),
            synthetic: true,
            test_inject_rx: Some(rx),
            devices: HashMap::new(),
            shared,
        }
    }

    #[cfg(test)]
    fn add_synthetic_fd(&mut self, fd: OwnedFd) {
        let raw = fd.as_raw_fd();
        // Ensure non-blocking mode for synthetic pipes.
        // SAFETY: fcntl on a valid fd.
        unsafe {
            let flags = libc::fcntl(raw, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        if epoll_add(self.epoll_fd.as_raw_fd(), raw) {
            let was_empty = self.devices.is_empty();
            self.devices.insert(
                raw,
                WatchedDevice {
                    _fd: fd,
                    path: None,
                    dev_ino: None,
                },
            );
            self.sync_device_count(was_empty);
        }
    }

    fn ensure_inotify_watch(&mut self) {
        if self.synthetic || self.inotify_wd >= 0 {
            return;
        }
        if self.inotify_fd.is_none() {
            // SAFETY: inotify_init1 with valid flags takes no pointers.
            let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if raw < 0 {
                return;
            }
            // SAFETY: raw is a valid newly created fd.
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            if !epoll_add(self.epoll_fd.as_raw_fd(), fd.as_raw_fd()) {
                return;
            }
            self.inotify_fd = Some(fd);
        }
        if let Some(ref inotify_fd) = self.inotify_fd
            && let Ok(c_path) = CString::new(self.input_dir.as_os_str().as_bytes())
        {
            let mask = libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_DELETE | libc::IN_MOVED_TO;
            // SAFETY: inotify_fd is valid and c_path is NUL-terminated.
            let wd =
                unsafe { libc::inotify_add_watch(inotify_fd.as_raw_fd(), c_path.as_ptr(), mask) };
            if wd >= 0 {
                self.inotify_wd = wd;
            }
        }
    }

    fn sync_device_count(&self, was_empty: bool) {
        let count = self.devices.len();
        if was_empty && count > 0 {
            // Freshly discovered devices start at 0s idle so unplugging and
            // re-plugging never jumps straight to a stale idle duration.
            self.shared
                .last_input_mono_usec
                .store(monotonic_micros(), Ordering::Release);
        }
        self.shared.watched_devices.store(count, Ordering::Release);
    }

    fn remove_device(&mut self, raw: RawFd) {
        if self.devices.remove(&raw).is_some() {
            epoll_del(self.epoll_fd.as_raw_fd(), raw);
            self.sync_device_count(false);
        }
    }

    fn rescan(&mut self) {
        if self.synthetic {
            return;
        }
        self.ensure_inotify_watch();

        let Ok(entries) = fs::read_dir(&self.input_dir) else {
            return;
        };

        let was_empty = self.devices.is_empty();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !is_event_device_name(name_str) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            use std::os::unix::fs::MetadataExt;
            let dev_ino = (meta.dev(), meta.ino());

            // Check if this exact path + (dev, ino) is already watched.
            let mut already_watched = false;
            let mut stale_fd = None;
            for (&fd, dev) in &self.devices {
                if dev.path.as_ref() == Some(&path) {
                    if dev.dev_ino == Some(dev_ino) {
                        already_watched = true;
                    } else {
                        stale_fd = Some(fd);
                    }
                    break;
                }
            }
            if already_watched {
                continue;
            }
            if let Some(old_fd) = stale_fd {
                self.remove_device(old_fd);
            }

            if let Some((fd, actual_dev_ino)) =
                open_trusted_input_device(&path, name_str, &self.sysfs_input_dir)
            {
                let raw = fd.as_raw_fd();
                if epoll_add(self.epoll_fd.as_raw_fd(), raw) {
                    self.devices.insert(
                        raw,
                        WatchedDevice {
                            _fd: fd,
                            path: Some(path),
                            dev_ino: Some(actual_dev_ino),
                        },
                    );
                }
            }
        }
        self.sync_device_count(was_empty);
    }

    fn drain_inotify(&self, fd: RawFd) -> bool {
        let mut buf = [0u8; 4096];
        let mut saw_any = false;
        loop {
            // SAFETY: reading into a valid stack buffer from a non-blocking inotify fd.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
            if n > 0 {
                saw_any = true;
            } else {
                break;
            }
        }
        saw_any
    }

    fn drain_device(&mut self, raw: RawFd) {
        let mut buf = [MaybeUninit::<InputEvent>::uninit(); 64];
        let mut saw_user_input = false;
        let mut disconnected = false;

        loop {
            let byte_len = buf.len() * size_of::<InputEvent>();
            // SAFETY: buf has byte_len writable bytes and raw is a valid non-blocking fd.
            let n = unsafe { libc::read(raw, buf.as_mut_ptr().cast::<libc::c_void>(), byte_len) };
            if n > 0 {
                let count = (n as usize) / size_of::<InputEvent>();
                for slot in &buf[..count] {
                    // SAFETY: read() initialized the first `n` bytes, covering `count` InputEvents.
                    let ev = unsafe { slot.assume_init() };
                    if is_user_input_event(ev.type_) {
                        saw_user_input = true;
                    }
                }
                if (n as usize) < byte_len {
                    break;
                }
            } else if n == 0 {
                disconnected = true;
                break;
            } else {
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EAGAIN) => break,
                    Some(libc::EINTR) => continue,
                    _ => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        if saw_user_input {
            self.shared
                .last_input_mono_usec
                .store(monotonic_micros(), Ordering::Release);
        }
        if disconnected {
            self.remove_device(raw);
        }
    }

    fn run(&mut self) {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 32];
        let mut last_rescan = Instant::now();

        loop {
            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }

            // SAFETY: epoll_fd is valid and events is a valid initialized buffer.
            let ready = unsafe {
                libc::epoll_wait(
                    self.epoll_fd.as_raw_fd(),
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    EPOLL_TIMEOUT_MS,
                )
            };

            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }

            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }

            let wake_raw = self.wake_fd.as_raw_fd();
            let inotify_raw = self.inotify_fd.as_ref().map(AsRawFd::as_raw_fd);
            let mut need_rescan = false;

            for ev in &events[..ready as usize] {
                let fd = ev.u64 as RawFd;
                let mask = ev.events;
                if fd == wake_raw {
                    drain_eventfd(wake_raw);
                    #[cfg(test)]
                    if let Some(ref rx) = self.test_inject_rx {
                        let injected: Vec<OwnedFd> = rx.try_iter().collect();
                        for new_fd in injected {
                            self.add_synthetic_fd(new_fd);
                        }
                    }
                } else if Some(fd) == inotify_raw {
                    if self.drain_inotify(fd) {
                        need_rescan = true;
                    }
                } else if self.devices.contains_key(&fd) {
                    if (mask & (libc::EPOLLIN as u32)) != 0 {
                        self.drain_device(fd);
                    }
                    if (mask & ((libc::EPOLLERR | libc::EPOLLHUP | libc::EPOLLRDHUP) as u32)) != 0
                        && self.devices.contains_key(&fd)
                    {
                        self.remove_device(fd);
                    }
                }
            }

            if !self.synthetic && (need_rescan || last_rescan.elapsed() >= RESCAN_INTERVAL) {
                self.rescan();
                last_rescan = Instant::now();
            }
        }
    }
}

/// Whether a filename inside `/dev/input` is an evdev event node (`event0`, `event12`, ...).
pub(super) fn is_event_device_name(name: &str) -> bool {
    name.strip_prefix("event")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether an `input_event` type represents real user keyboard or pointer activity.
///
/// Ignores `EV_SYN` sync markers, `EV_LED` feedback (e.g. CapsLock LED set by
/// the OS), `EV_SND`, `EV_REP`, `EV_PWR`, etc.
pub(super) fn is_user_input_event(ev_type: u16) -> bool {
    matches!(ev_type, EV_KEY | EV_REL | EV_ABS)
}

/// Check device node ownership and mode from `fstat`.
///
/// Only root-owned (`uid == 0`), non-world-writable character devices are trusted.
pub(super) fn is_trusted_device_stat(mode: libc::mode_t, uid: libc::uid_t) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFCHR && uid == 0 && (mode & 0o002) == 0
}

/// Reject virtual `uinput` devices based on their `EVIOCGID` bus type or
/// canonical sysfs device path.
///
/// Physical devices (`/sys/devices/pci*`, `/sys/devices/platform*`, ...) and
/// Bluetooth `uhid` devices (`/sys/devices/virtual/misc/uhid/...`) are allowed.
pub(super) fn is_virtual_uinput_device(bustype: u16, sysfs_canonical: Option<&Path>) -> bool {
    if bustype == BUS_VIRTUAL {
        return true;
    }
    sysfs_canonical.is_some_and(|p| p.starts_with(VIRTUAL_UINPUT_PREFIX))
}

/// Test bit `bit` in a Linux evdev capability bitmask byte slice.
pub(super) fn bit_is_set(mask: &[u8], bit: usize) -> bool {
    mask.get(bit / 8)
        .is_some_and(|byte| (byte & (1u8 << (bit % 8))) != 0)
}

/// Whether evdev capability bitmasks identify a keyboard or pointer device
/// (mouse, touchpad, touchscreen, trackpoint) rather than a power button,
/// audio jack, or sensor.
pub(super) fn is_keyboard_or_pointer_caps(
    ev_bits: &[u8],
    key_bits: &[u8],
    rel_bits: &[u8],
    abs_bits: &[u8],
) -> bool {
    let has_rel_pointer = bit_is_set(ev_bits, EV_REL as usize)
        && (bit_is_set(rel_bits, REL_X)
            || bit_is_set(rel_bits, REL_Y)
            || bit_is_set(rel_bits, REL_WHEEL)
            || bit_is_set(rel_bits, REL_HWHEEL));

    let has_abs_pointer = bit_is_set(ev_bits, EV_ABS as usize)
        && ((bit_is_set(abs_bits, ABS_X) && bit_is_set(abs_bits, ABS_Y))
            || (bit_is_set(abs_bits, ABS_MT_POSITION_X)
                && bit_is_set(abs_bits, ABS_MT_POSITION_Y)));

    let has_keyboard_or_buttons = bit_is_set(ev_bits, EV_KEY as usize)
        && ((KEY_ESC..=KEY_SPACE).any(|k| bit_is_set(key_bits, k))
            || bit_is_set(key_bits, BTN_LEFT)
            || bit_is_set(key_bits, BTN_TOUCH));

    has_rel_pointer || has_abs_pointer || has_keyboard_or_buttons
}

fn open_trusted_input_device(
    path: &Path,
    event_name: &str,
    sysfs_input_dir: &Path,
) -> Option<(OwnedFd, (libc::dev_t, libc::ino_t))> {
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    // SAFETY: c_path is a valid NUL-terminated string.
    let raw = unsafe { libc::open(c_path.as_ptr(), flags) };
    if raw < 0 {
        return None;
    }
    // SAFETY: raw is a valid newly opened file descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };

    let mut st = MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: fd is valid and st points to writable memory.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: fstat succeeded and initialized st.
    let st = unsafe { st.assume_init() };
    if !is_trusted_device_stat(st.st_mode, st.st_uid) {
        return None;
    }

    let mut id = InputId::default();
    // SAFETY: EVIOCGID writes an InputId struct into `id`.
    if unsafe { libc::ioctl(fd.as_raw_fd(), EVIOCGID, &mut id) } < 0 {
        return None;
    }

    let sysfs_device = sysfs_input_dir.join(event_name).join("device");
    let sysfs_canonical = fs::canonicalize(&sysfs_device).ok();
    if is_virtual_uinput_device(id.bustype, sysfs_canonical.as_deref()) {
        return None;
    }

    let mut ev_bits = [0u8; EV_BITS_LEN];
    // SAFETY: EVIOCGBIT(0, EV_BITS_LEN) writes at most EV_BITS_LEN bytes.
    if unsafe {
        libc::ioctl(
            fd.as_raw_fd(),
            eviocgbit(0, ev_bits.len()),
            ev_bits.as_mut_ptr(),
        )
    } < 0
    {
        return None;
    }

    let mut key_bits = [0u8; KEY_BITS_LEN];
    if bit_is_set(&ev_bits, EV_KEY as usize) {
        // SAFETY: EVIOCGBIT(EV_KEY, KEY_BITS_LEN) writes at most KEY_BITS_LEN bytes.
        let _ = unsafe {
            libc::ioctl(
                fd.as_raw_fd(),
                eviocgbit(EV_KEY as u8, key_bits.len()),
                key_bits.as_mut_ptr(),
            )
        };
    }

    let mut rel_bits = [0u8; REL_BITS_LEN];
    if bit_is_set(&ev_bits, EV_REL as usize) {
        // SAFETY: EVIOCGBIT(EV_REL, REL_BITS_LEN) writes at most REL_BITS_LEN bytes.
        let _ = unsafe {
            libc::ioctl(
                fd.as_raw_fd(),
                eviocgbit(EV_REL as u8, rel_bits.len()),
                rel_bits.as_mut_ptr(),
            )
        };
    }

    let mut abs_bits = [0u8; ABS_BITS_LEN];
    if bit_is_set(&ev_bits, EV_ABS as usize) {
        // SAFETY: EVIOCGBIT(EV_ABS, ABS_BITS_LEN) writes at most ABS_BITS_LEN bytes.
        let _ = unsafe {
            libc::ioctl(
                fd.as_raw_fd(),
                eviocgbit(EV_ABS as u8, abs_bits.len()),
                abs_bits.as_mut_ptr(),
            )
        };
    }

    if !is_keyboard_or_pointer_caps(&ev_bits, &key_bits, &rel_bits, &abs_bits) {
        return None;
    }

    Some((fd, (st.st_dev, st.st_ino)))
}
