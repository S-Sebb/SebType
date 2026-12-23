//! `IbusPortal` D-Bus service owning exported `IbusContext`s and tracking client disconnects.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[cfg(has_system_libs)]
use std::fmt::Write as _;
#[cfg(has_system_libs)]
use std::ptr;

use crate::app::{EventLoopPtr, FrontendSink, SebTypeApp};
#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_bus_add_object_vtable, sd_bus_creds, sd_bus_creds_get_comm, sd_bus_creds_get_pid,
    sd_bus_error, sd_bus_error_set, sd_bus_match_signal, sd_bus_message, sd_bus_message_get_sender,
    sd_bus_message_read, sd_bus_query_sender_creds, sd_bus_release_name,
    sd_bus_reply_method_return, sd_bus_request_name, sd_bus_slot, sd_bus_vtable,
    sd_event_add_defer, sd_event_source, sd_event_source_set_enabled, vtable_end, vtable_method,
    vtable_start, SD_BUS_CREDS_COMM, SD_BUS_CREDS_PID, SD_BUS_ERROR_FAILED,
    SD_BUS_NAME_ALLOW_REPLACEMENT, SD_BUS_NAME_REPLACE_EXISTING, SD_BUS_VTABLE_UNPRIVILEGED,
    SD_EVENT_ONESHOT,
};
use crate::ibus_portal::bus::BusPtr;
#[cfg(has_system_libs)]
use crate::ibus_portal::bus::{
    read_proc_comm, OwnedBusCreds, BUS_NAME, PORTAL_INTERFACE, PORTAL_PATH,
};
use crate::ibus_portal::context::IbusContext;
#[cfg(has_system_libs)]
use crate::ibus_portal::ibus;

#[cfg(has_system_libs)]
static PORTAL_VTABLE: [sd_bus_vtable; 3] = [
    vtable_start(0),
    vtable_method(
        b"CreateInputContext\0",
        b"s\0",
        b"o\0",
        IbusPortal::on_create_input_context,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_end(),
];

#[allow(dead_code)]
struct IbusPortalState {
    #[cfg(has_system_libs)]
    portal_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    owner_watch_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    destroy_defer: *mut sd_event_source,
    name_acquired: bool,
    next_id: u64,
    contexts: HashMap<u64, Rc<IbusContext>>,
    pending_destroy: Vec<u64>,
    focused: Option<Rc<IbusContext>>,
}

#[allow(dead_code)]
pub struct IbusPortal {
    app: Rc<SebTypeApp>,
    bus: BusPtr,
    event: EventLoopPtr,
    state: RefCell<IbusPortalState>,
}

impl IbusPortal {
    pub fn new(app: Rc<SebTypeApp>, bus: BusPtr, event: EventLoopPtr) -> Rc<Self> {
        Rc::new(Self {
            app,
            bus,
            event,
            state: RefCell::new(IbusPortalState {
                #[cfg(has_system_libs)]
                portal_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                owner_watch_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                destroy_defer: ptr::null_mut(),
                name_acquired: false,
                next_id: 1,
                contexts: HashMap::new(),
                pending_destroy: Vec::new(),
                focused: None,
            }),
        })
    }

    pub fn app(&self) -> &Rc<SebTypeApp> {
        &self.app
    }

    pub fn focused_context(&self) -> Option<Rc<IbusContext>> {
        self.state.borrow().focused.clone()
    }

    pub fn context_count(&self) -> usize {
        self.state.borrow().contexts.len()
    }

    #[cfg(has_system_libs)]
    pub(crate) fn get_context(&self, id: u64) -> Option<Rc<IbusContext>> {
        self.state.borrow().contexts.get(&id).cloned()
    }

    pub fn start(self: &Rc<Self>) -> bool {
        #[cfg(not(has_system_libs))]
        {
            false
        }
        #[cfg(has_system_libs)]
        {
            if self.bus.is_null() || self.event.is_null() {
                return false;
            }
            let weak_dbg = Rc::downgrade(self);
            self.app
                .add_debug_info_contributor(Rc::new(move |out: &mut String| {
                    if let Some(p) = weak_dbg.upgrade() {
                        let st = p.state.borrow();
                        let _ = writeln!(
                            out,
                            "ibus_portal={}",
                            if st.name_acquired {
                                "active"
                            } else {
                                "inactive"
                            }
                        );
                        let _ = writeln!(out, "ibus_contexts={}", st.contexts.len());
                    }
                }));

            let userdata = Rc::as_ptr(self) as *mut c_void;
            let mut portal_slot = ptr::null_mut();
            // SAFETY: `self.bus` is live, `PORTAL_VTABLE` is `'static`, and `stop()` unrefs
            // `portal_slot` before `IbusPortal` is dropped.
            let r = unsafe {
                sd_bus_add_object_vtable(
                    self.bus,
                    &mut portal_slot,
                    PORTAL_PATH.as_ptr() as *const c_char,
                    PORTAL_INTERFACE.as_ptr() as *const c_char,
                    PORTAL_VTABLE.as_ptr(),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: failed to export IBus portal vtable: {}",
                    libc_sys::strerror_string(-r)
                );
                return false;
            }
            self.state.borrow_mut().portal_slot = portal_slot;

            let mut owner_slot = ptr::null_mut();
            // SAFETY: `self.bus` is live and `stop()` unrefs `owner_watch_slot` before drop.
            let r = unsafe {
                sd_bus_match_signal(
                    self.bus,
                    &mut owner_slot,
                    b"org.freedesktop.DBus\0".as_ptr() as *const c_char,
                    b"/org/freedesktop/DBus\0".as_ptr() as *const c_char,
                    b"org.freedesktop.DBus\0".as_ptr() as *const c_char,
                    b"NameOwnerChanged\0".as_ptr() as *const c_char,
                    Some(Self::on_name_owner_changed),
                    userdata,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: warning: IBus NameOwnerChanged watch failed: {}",
                    libc_sys::strerror_string(-r)
                );
            } else {
                self.state.borrow_mut().owner_watch_slot = owner_slot;
            }

            // SAFETY: `self.bus` is live and `BUS_NAME` is NUL-terminated.
            let r = unsafe {
                sd_bus_request_name(
                    self.bus,
                    BUS_NAME.as_ptr() as *const c_char,
                    SD_BUS_NAME_REPLACE_EXISTING | SD_BUS_NAME_ALLOW_REPLACEMENT,
                )
            };
            if r < 0 {
                eprintln!(
                    "sebtype-im: warning: could not claim org.freedesktop.portal.IBus: {}",
                    libc_sys::strerror_string(-r)
                );
                return false;
            }
            self.state.borrow_mut().name_acquired = true;
            true
        }
    }

    pub fn stop(&self) {
        let focused = {
            let mut st = self.state.borrow_mut();
            #[cfg(has_system_libs)]
            // SAFETY: `destroy_defer` is an owned `sd_event_source*` or null.
            unsafe {
                systemd::unref_event_source(&mut st.destroy_defer);
            }
            st.pending_destroy.clear();
            st.focused.take()
        };
        if let Some(f) = focused {
            self.app.with_core_mut(|c| c.set_scope("", false));
            let sink: Rc<dyn FrontendSink> = f as Rc<dyn FrontendSink>;
            self.app.clear_active_frontend(&sink);
        }
        let contexts: Vec<Rc<IbusContext>> = {
            let mut st = self.state.borrow_mut();
            st.contexts.drain().map(|(_, v)| v).collect()
        };
        for c in contexts {
            c.unexport();
        }
        #[cfg(has_system_libs)]
        {
            let mut st = self.state.borrow_mut();
            if st.name_acquired && !self.bus.is_null() {
                // SAFETY: `self.bus` is non-null and we acquired `BUS_NAME` in `start()`.
                unsafe {
                    sd_bus_release_name(self.bus, BUS_NAME.as_ptr() as *const c_char);
                }
                st.name_acquired = false;
            }
            // SAFETY: Both slots are owned `sd_bus_slot*` handles or null.
            unsafe {
                systemd::unref_bus_slot(&mut st.owner_watch_slot);
                systemd::unref_bus_slot(&mut st.portal_slot);
            }
        }
    }

    pub fn focus_context(&self, ctx: &Rc<IbusContext>) {
        let prev = {
            let mut st = self.state.borrow_mut();
            if st
                .focused
                .as_ref()
                .map(|cur| Rc::ptr_eq(cur, ctx))
                .unwrap_or(false)
            {
                return;
            }
            st.focused.replace(Rc::clone(ctx))
        };
        if let Some(old) = prev {
            old.on_focus_out();
        }
        ctx.on_focus_in();
    }

    pub fn unfocus_context(&self, ctx: &Rc<IbusContext>) {
        let matched = {
            let mut st = self.state.borrow_mut();
            let same = st
                .focused
                .as_ref()
                .map(|cur| Rc::ptr_eq(cur, ctx))
                .unwrap_or(false);
            if same {
                st.focused = None;
                true
            } else {
                false
            }
        };
        if matched {
            ctx.on_focus_out();
        }
    }

    pub fn schedule_destroy_context(&self, id: u64) {
        #[cfg(not(has_system_libs))]
        {
            self.destroy_context_now(id);
        }
        #[cfg(has_system_libs)]
        {
            if self.event.is_null() {
                self.destroy_context_now(id);
                return;
            }
            let mut st = self.state.borrow_mut();
            st.pending_destroy.push(id);
            if st.destroy_defer.is_null() {
                let mut src = ptr::null_mut();
                // SAFETY: `self.event` is live and `stop()` unrefs `destroy_defer` before drop.
                unsafe {
                    sd_event_add_defer(
                        self.event,
                        &mut src,
                        Some(Self::on_destroy_defer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.destroy_defer = src;
            } else {
                // SAFETY: `st.destroy_defer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_enabled(st.destroy_defer, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    fn destroy_context_now(&self, id: u64) {
        let (removed, was_focused) = {
            let mut st = self.state.borrow_mut();
            let Some(ctx) = st.contexts.remove(&id) else {
                return;
            };
            let was_focused = st
                .focused
                .as_ref()
                .map(|f| Rc::ptr_eq(f, &ctx))
                .unwrap_or(false);
            if was_focused {
                st.focused = None;
            }
            (ctx, was_focused)
        };
        if was_focused {
            self.app.with_core_mut(|c| {
                c.clear();
                c.set_scope("", false);
            });
            let sink: Rc<dyn FrontendSink> = Rc::clone(&removed) as Rc<dyn FrontendSink>;
            self.app.clear_active_frontend(&sink);
        }
        if !removed.named_app() {
            self.app.forget_app(removed.app_id());
        }
        removed.unexport();
    }

    #[cfg(has_system_libs)]
    fn destroy_contexts_for_sender(&self, sender: &str) {
        let to_remove: Vec<u64> = self
            .state
            .borrow()
            .contexts
            .iter()
            .filter(|(_, ctx)| ctx.sender() == sender)
            .map(|(&id, _)| id)
            .collect();
        for id in to_remove {
            self.destroy_context_now(id);
        }
    }

    #[cfg(has_system_libs)]
    unsafe fn resolve_app_identity(
        m: *mut sd_bus_message,
        client_name: &str,
        id: u64,
    ) -> (String, bool) {
        let normalized = ibus::normalize_client_name(client_name);
        if !normalized.is_empty() {
            return (normalized.to_string(), true);
        }
        // SAFETY: `m` is a valid incoming `sd_bus_message*`; `OwnedBusCreds` guarantees unref.
        unsafe {
            let mut raw_creds: *mut sd_bus_creds = ptr::null_mut();
            if sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID | SD_BUS_CREDS_COMM, &mut raw_creds)
                >= 0
            {
                if let Some(creds) = OwnedBusCreds::from_raw(raw_creds) {
                    let mut comm: *const c_char = ptr::null();
                    if sd_bus_creds_get_comm(creds.as_ptr(), &mut comm) >= 0
                        && !comm.is_null()
                        && *comm != 0
                    {
                        let name = CStr::from_ptr(comm).to_string_lossy().into_owned();
                        return (name, true);
                    }
                    let mut pid: i32 = 0;
                    if sd_bus_creds_get_pid(creds.as_ptr(), &mut pid) >= 0 && pid > 0 {
                        let proc_comm = read_proc_comm(pid);
                        if !proc_comm.is_empty() {
                            return (proc_comm, true);
                        }
                    }
                }
            }
        }
        (format!("ibus-ic-{id}"), false)
    }

    #[cfg(has_system_libs)]
    unsafe fn resolve_authenticated_scope(m: *mut sd_bus_message) -> String {
        if m.is_null() {
            return String::new();
        }
        // SAFETY: `m` is a valid incoming `sd_bus_message*`; `OwnedBusCreds` guarantees unref.
        unsafe {
            let mut raw_creds: *mut sd_bus_creds = ptr::null_mut();
            if sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID, &mut raw_creds) < 0 {
                return String::new();
            }
            let Some(creds) = OwnedBusCreds::from_raw(raw_creds) else {
                return String::new();
            };
            let mut pid: i32 = 0;
            if sd_bus_creds_get_pid(creds.as_ptr(), &mut pid) >= 0 && pid > 0 {
                ibus::scope_from_authenticated_pid(pid)
            } else {
                String::new()
            }
        }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_destroy_defer(
        _src: *mut sd_event_source,
        userdata: *mut c_void,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusPortal` pointer whose `stop()` cancels this source.
        let this = unsafe { &*(userdata as *const Self) };
        let ids = std::mem::take(&mut this.state.borrow_mut().pending_destroy);
        for id in ids {
            this.destroy_context_now(id);
        }
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_create_input_context(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        let ptr = userdata as *const Self;
        // SAFETY: `userdata` came from `Rc::as_ptr(self)` in `start()` and stays alive until
        // `stop()` unregisters `PORTAL_VTABLE`; incrementing strong count borrows a temporary `Rc`.
        let this_rc = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };

        let mut client_name: *const c_char = ptr::null();
        // SAFETY: `m` has method signature `"s"` per `PORTAL_VTABLE`.
        let r =
            unsafe { sd_bus_message_read(m, b"s\0".as_ptr() as *const c_char, &mut client_name) };
        if r < 0 {
            return r;
        }
        let client_str = if client_name.is_null() {
            ""
        } else {
            // SAFETY: `client_name` is a NUL-terminated string borrowed from `m`.
            unsafe { CStr::from_ptr(client_name) }
                .to_str()
                .unwrap_or("")
        };

        let id = {
            let mut st = this_rc.state.borrow_mut();
            let id = st.next_id;
            st.next_id += 1;
            id
        };
        let path = format!(
            "/org/freedesktop/IBus/InputContext_{}_{}",
            libc_sys::getpid_portable(),
            id
        );
        // SAFETY: `m` is a valid incoming `sd_bus_message*`.
        let sender_ptr = unsafe { sd_bus_message_get_sender(m) };
        let sender = if sender_ptr.is_null() {
            String::new()
        } else {
            // SAFETY: `sender_ptr` is a NUL-terminated unique D-Bus name borrowed from `m`.
            unsafe { CStr::from_ptr(sender_ptr) }
                .to_string_lossy()
                .into_owned()
        };
        // SAFETY: `m` is a valid incoming `sd_bus_message*`.
        let (app_id, named_app) = unsafe { Self::resolve_app_identity(m, client_str, id) };
        // SAFETY: `m` is a valid incoming `sd_bus_message*`.
        let auth_scope = unsafe { Self::resolve_authenticated_scope(m) };

        let ctx = IbusContext::new(
            &this_rc,
            id,
            path.clone(),
            sender,
            app_id,
            named_app,
            auth_scope,
        );
        if !ctx.export_on_bus(this_rc.bus) {
            // SAFETY: `ret_error` is a valid `sd_bus_error*` out-parameter.
            return unsafe {
                sd_bus_error_set(
                    ret_error,
                    SD_BUS_ERROR_FAILED.as_ptr() as *const c_char,
                    b"Failed to export IBus InputContext\0".as_ptr() as *const c_char,
                )
            };
        }
        this_rc.state.borrow_mut().contexts.insert(id, ctx);
        let path_c = CString::new(path).unwrap_or_default();
        // SAFETY: Replying with object path `"o"` matching `PORTAL_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"o\0".as_ptr() as *const c_char, path_c.as_ptr()) }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_name_owner_changed(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusPortal` registered with `sd_bus_match_signal`.
        let this = unsafe { &*(userdata as *const Self) };
        let (mut name, mut old_owner, mut new_owner): (*const c_char, *const c_char, *const c_char) =
            (ptr::null(), ptr::null(), ptr::null());
        // SAFETY: `NameOwnerChanged` carries signature `"sss"`.
        if unsafe {
            sd_bus_message_read(
                m,
                b"sss\0".as_ptr() as *const c_char,
                &mut name,
                &mut old_owner,
                &mut new_owner,
            )
        } < 0
        {
            return 0;
        }
        // SAFETY: Any non-null pointers read above are NUL-terminated C strings borrowed from `m`.
        unsafe {
            if !name.is_null()
                && !old_owner.is_null()
                && *old_owner != 0
                && CStr::from_ptr(name).to_bytes() == CStr::from_ptr(old_owner).to_bytes()
                && (new_owner.is_null() || *new_owner == 0)
            {
                let owner = CStr::from_ptr(old_owner).to_string_lossy().into_owned();
                this.destroy_contexts_for_sender(&owner);
            }
        }
        0
    }
}

impl Drop for IbusPortal {
    fn drop(&mut self) {
        self.stop();
    }
}
