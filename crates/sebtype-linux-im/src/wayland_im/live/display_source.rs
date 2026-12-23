//! `sd-event` IO source integration for a `wl_display` connection with bounded sync roundtrips.

use std::cell::RefCell;
use std::ffi::{c_int, c_void};
use std::ptr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_io, sd_event_source, sd_event_source_set_io_events,
    sd_event_source_set_prepare,
};
use crate::ffi::wayland as wl;

struct DisplaySourceInner {
    display: *mut wl::wl_display,
    io_source: *mut sd_event_source,
    sync_cb: *mut wl::wl_callback,
    on_disconnect: Option<Rc<dyn Fn()>>,
    read_prepared: bool,
    syncing: bool,
}

pub struct WaylandDisplaySource {
    inner: Box<RefCell<DisplaySourceInner>>,
}

impl Default for WaylandDisplaySource {
    fn default() -> Self {
        Self::new()
    }
}

impl WaylandDisplaySource {
    pub fn new() -> Self {
        Self {
            inner: Box::new(RefCell::new(DisplaySourceInner {
                display: ptr::null_mut(),
                io_source: ptr::null_mut(),
                sync_cb: ptr::null_mut(),
                on_disconnect: None,
                read_prepared: false,
                syncing: false,
            })),
        }
    }

    pub fn attached(&self) -> bool {
        !self.inner.borrow().io_source.is_null()
    }

    pub fn read_prepared(&self) -> bool {
        self.inner.borrow().read_prepared
    }

    // `event` and `display` are null-checked C handle pointers owned by the Wayland event loop.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn attach(
        &self,
        event: *mut sd_event,
        display: *mut wl::wl_display,
        on_disconnect: Rc<dyn Fn()>,
    ) -> bool {
        self.detach();
        if event.is_null() || display.is_null() {
            return false;
        }
        // SAFETY: `display` is non-null and connected per caller contract.
        let fd = unsafe { wl::wl_display_get_fd(display) };
        if fd < 0 {
            return false;
        }

        let userdata = (&*self.inner as *const RefCell<DisplaySourceInner>) as *mut c_void;
        let mut io_source = ptr::null_mut();
        // SAFETY: `event` is live, `fd` is owned by `display`, and `detach()` unrefs `io_source`
        // before `self.inner` (heap-boxed with stable address) is dropped.
        let r = unsafe {
            sd_event_add_io(
                event,
                &mut io_source,
                fd,
                libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR,
                Some(Self::on_io),
                userdata,
            )
        };
        if r < 0 {
            return false;
        }
        // SAFETY: `io_source` was just allocated by `sd_event_add_io`.
        let r = unsafe { sd_event_source_set_prepare(io_source, Some(Self::on_prepare)) };
        if r < 0 {
            // SAFETY: Cleaning up `io_source` on prepare registration failure.
            unsafe {
                systemd::sd_event_source_unref(io_source);
            }
            return false;
        }
        let mut inner = self.inner.borrow_mut();
        inner.display = display;
        inner.io_source = io_source;
        inner.on_disconnect = Some(on_disconnect);
        inner.read_prepared = false;
        true
    }

    pub fn detach(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.sync_cb.is_null() {
            // SAFETY: `sync_cb` is an owned `wl_callback*`.
            unsafe { wl::wl_proxy_destroy(inner.sync_cb as *mut wl::wl_proxy) };
            inner.sync_cb = ptr::null_mut();
        }
        if inner.read_prepared && !inner.display.is_null() {
            // SAFETY: `wl_display_prepare_read` succeeded earlier on `inner.display`.
            unsafe { wl::wl_display_cancel_read(inner.display) };
            inner.read_prepared = false;
        }
        // SAFETY: `inner.io_source` is an owned `sd_event_source*` or null.
        unsafe {
            systemd::unref_event_source(&mut inner.io_source);
        }
        inner.display = ptr::null_mut();
        inner.on_disconnect = None;
    }

    pub fn sync(&self, timeout_ms: i32) -> bool {
        let display = {
            let mut inner = self.inner.borrow_mut();
            if inner.display.is_null() || inner.syncing {
                return false;
            }
            inner.syncing = true;
            if inner.read_prepared {
                // SAFETY: Canceling our pending read lock before synchronous roundtrip.
                unsafe { wl::wl_display_cancel_read(inner.display) };
                inner.read_prepared = false;
            }
            inner.display
        };

        struct SyncGuard<'a>(&'a RefCell<DisplaySourceInner>);
        impl Drop for SyncGuard<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().syncing = false;
            }
        }
        let _guard = SyncGuard(&self.inner);

        let disconnect = || -> bool {
            let cb = self.inner.borrow().on_disconnect.clone();
            self.detach();
            if let Some(f) = cb {
                f();
            }
            false
        };

        // SAFETY: `display` is live while attached.
        if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
            return disconnect();
        }
        if self.inner.borrow().display.is_null() {
            return false;
        }

        struct SyncState {
            done: bool,
        }
        unsafe extern "C" fn on_done(data: *mut c_void, _: *mut wl::wl_callback, _: u32) {
            // SAFETY: `data` points to the stack-pinned `SyncState` while `sync_cb` is destroyed
            // before `sync()` returns.
            unsafe {
                (*(data as *mut SyncState)).done = true;
            }
        }
        static SYNC_LISTENER: wl::wl_callback_listener = wl::wl_callback_listener { done: on_done };

        let mut state = SyncState { done: false };
        // SAFETY: `display` is live; `wl_display_sync` allocates a `wl_callback*`.
        let cb = unsafe { wl::wl_display_sync(display) };
        if cb.is_null() {
            return disconnect();
        }
        self.inner.borrow_mut().sync_cb = cb;
        // SAFETY: `cb` is owned by `self.inner.sync_cb` and always destroyed before `state` leaves scope.
        unsafe {
            wl::wl_proxy_add_listener(
                cb as *mut wl::wl_proxy,
                (&SYNC_LISTENER as *const wl::wl_callback_listener) as *const *const c_void,
                (&mut state as *mut SyncState) as *mut c_void,
            );
        }

        // SAFETY: `display` is live.
        let fd = unsafe { wl::wl_display_get_fd(display) };
        if fd < 0 {
            return disconnect();
        }

        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        while !state.done && !self.inner.borrow().display.is_null() {
            // SAFETY: Standard libwayland prepare_read / dispatch_pending loop on live `display`.
            while unsafe { wl::wl_display_prepare_read(display) } != 0 {
                // SAFETY: `display` is live.
                if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
                    return disconnect();
                }
                if self.inner.borrow().display.is_null() {
                    return false;
                }
                if state.done {
                    break;
                }
            }
            if state.done || self.inner.borrow().display.is_null() {
                break;
            }

            let mut need_out = false;
            // SAFETY: `display` is live; flush writes queued requests before polling.
            while unsafe { wl::wl_display_flush(display) } < 0 {
                let e = libc_sys::last_errno();
                if e == libc_sys::EAGAIN {
                    need_out = true;
                    break;
                }
                if e == libc_sys::EINTR {
                    continue;
                }
                // SAFETY: Canceling the read prepared above before disconnecting.
                unsafe { wl::wl_display_cancel_read(display) };
                return disconnect();
            }

            let now = Instant::now();
            let expired = now >= deadline;
            let remain_ms = if expired {
                0
            } else {
                deadline.saturating_duration_since(now).as_millis().max(1) as i32
            };
            let mut pfd = libc_sys::pollfd {
                fd,
                events: libc_sys::POLLIN | if need_out { libc_sys::POLLOUT } else { 0 },
                revents: 0,
            };
            // SAFETY: `pfd` is a valid single-element `pollfd` array for `poll(2)`.
            let pr = unsafe { libc_sys::poll(&mut pfd, 1, remain_ms) };
            if pr < 0 {
                // SAFETY: Canceling prepared read on poll error/EINTR.
                unsafe { wl::wl_display_cancel_read(display) };
                if libc_sys::last_errno() == libc_sys::EINTR {
                    continue;
                }
                return disconnect();
            }
            if pr == 0 {
                // SAFETY: Canceling prepared read on timeout.
                unsafe { wl::wl_display_cancel_read(display) };
                break;
            }
            if (pfd.revents & (libc_sys::POLLERR | libc_sys::POLLNVAL)) != 0 {
                // SAFETY: Canceling prepared read before disconnect.
                unsafe { wl::wl_display_cancel_read(display) };
                return disconnect();
            }
            if (pfd.revents & libc_sys::POLLIN) != 0 {
                // SAFETY: `wl_display_prepare_read` succeeded above; consume events and dispatch.
                if unsafe { wl::wl_display_read_events(display) } < 0 {
                    return disconnect();
                }
                // SAFETY: `display` is live.
                if unsafe { wl::wl_display_dispatch_pending(display) } < 0 {
                    return disconnect();
                }
                if self.inner.borrow().display.is_null() {
                    return false;
                }
                if expired && !state.done {
                    break;
                }
            } else if (pfd.revents & libc_sys::POLLHUP) != 0 {
                // SAFETY: Canceling prepared read on hangup.
                unsafe { wl::wl_display_cancel_read(display) };
                return disconnect();
            } else {
                // SAFETY: Canceling prepared read when only POLLOUT fired.
                unsafe { wl::wl_display_cancel_read(display) };
                if expired {
                    break;
                }
            }
        }

        let cb_to_destroy = {
            let mut inner = self.inner.borrow_mut();
            let p = inner.sync_cb;
            inner.sync_cb = ptr::null_mut();
            p
        };
        if !cb_to_destroy.is_null() {
            // SAFETY: `cb_to_destroy` is our owned `wl_callback*` destroyed before `state` drops.
            unsafe { wl::wl_proxy_destroy(cb_to_destroy as *mut wl::wl_proxy) };
        }
        state.done
    }

    unsafe fn detach_and_notify(cell: &RefCell<DisplaySourceInner>) {
        let cb = {
            let mut inner = cell.borrow_mut();
            // SAFETY: Owned Wayland callback, display read state, and `sd_event_source*` are
            // cleaned up once before notifying disconnect.
            unsafe {
                if !inner.sync_cb.is_null() {
                    wl::wl_proxy_destroy(inner.sync_cb as *mut wl::wl_proxy);
                    inner.sync_cb = ptr::null_mut();
                }
                if inner.read_prepared && !inner.display.is_null() {
                    wl::wl_display_cancel_read(inner.display);
                    inner.read_prepared = false;
                }
                systemd::unref_event_source(&mut inner.io_source);
            }
            inner.display = ptr::null_mut();
            inner.on_disconnect.take()
        };
        if let Some(f) = cb {
            f();
        }
    }

    unsafe extern "C" fn on_prepare(src: *mut sd_event_source, userdata: *mut c_void) -> c_int {
        // SAFETY: `userdata` is the heap-boxed `RefCell<DisplaySourceInner>` registered in `attach`.
        let cell = unsafe { &*(userdata as *const RefCell<DisplaySourceInner>) };
        let display = {
            let mut inner = cell.borrow_mut();
            if inner.display.is_null() {
                return 0;
            }
            if inner.read_prepared {
                // SAFETY: Canceling any stale prepared read before preparing anew.
                unsafe { wl::wl_display_cancel_read(inner.display) };
                inner.read_prepared = false;
            }
            inner.display
        };

        // SAFETY: Standard libwayland prepare_read loop on live `display`.
        unsafe {
            while wl::wl_display_prepare_read(display) != 0 {
                if wl::wl_display_dispatch_pending(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if cell.borrow().display.is_null() {
                    return 0;
                }
            }
            cell.borrow_mut().read_prepared = true;

            let mut events = libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR;
            if wl::wl_display_flush(display) < 0 {
                if libc_sys::last_errno() == libc_sys::EAGAIN {
                    events |= libc_sys::EPOLLOUT;
                } else {
                    wl::wl_display_cancel_read(display);
                    cell.borrow_mut().read_prepared = false;
                    Self::detach_and_notify(cell);
                    return 0;
                }
            }
            sd_event_source_set_io_events(src, events);
        }
        0
    }

    unsafe extern "C" fn on_io(
        _src: *mut sd_event_source,
        _fd: c_int,
        revents: u32,
        userdata: *mut c_void,
    ) -> c_int {
        // SAFETY: `userdata` is the heap-boxed `RefCell<DisplaySourceInner>` registered in `attach`.
        let cell = unsafe { &*(userdata as *const RefCell<DisplaySourceInner>) };
        let display = cell.borrow().display;
        if display.is_null() {
            return 0;
        }

        // SAFETY: `display` is live while attached; `detach_and_notify` cleans up on error/hangup.
        unsafe {
            if (revents & (libc_sys::EPOLLHUP | libc_sys::EPOLLERR)) != 0 {
                Self::detach_and_notify(cell);
                return 0;
            }

            if (revents & libc_sys::EPOLLIN) != 0 {
                let was_prepared = {
                    let mut inner = cell.borrow_mut();
                    let w = inner.read_prepared;
                    inner.read_prepared = false;
                    w
                };
                if was_prepared && wl::wl_display_read_events(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if wl::wl_display_dispatch_pending(display) < 0 {
                    Self::detach_and_notify(cell);
                    return 0;
                }
                if cell.borrow().display.is_null() {
                    return 0;
                }
            } else {
                let mut inner = cell.borrow_mut();
                if inner.read_prepared {
                    wl::wl_display_cancel_read(display);
                    inner.read_prepared = false;
                }
            }

            if (revents & libc_sys::EPOLLOUT) != 0
                && wl::wl_display_flush(display) < 0
                && libc_sys::last_errno() != libc_sys::EAGAIN
            {
                Self::detach_and_notify(cell);
                return 0;
            }
        }
        0
    }
}

impl Drop for WaylandDisplaySource {
    fn drop(&mut self) {
        self.detach();
    }
}
