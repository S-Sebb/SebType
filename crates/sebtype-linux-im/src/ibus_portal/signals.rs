//! `sd-bus` vtables, signal emission, and D-Bus method/property callbacks for [`IbusContext`].

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::rc::Rc;

use sebtype_core::{is_modifier, modifier, types_text, Page};

use crate::app::FrontendSink;
use crate::ffi::libc_sys;
use crate::ffi::systemd::{
    self, sd_bus, sd_bus_add_object_vtable, sd_bus_error, sd_bus_error_setf,
    sd_bus_get_current_message, sd_bus_message, sd_bus_message_append, sd_bus_message_append_basic,
    sd_bus_message_get_sender, sd_bus_message_new_signal, sd_bus_message_read,
    sd_bus_message_set_destination, sd_bus_reply_method_return, sd_bus_send, sd_bus_vtable,
    vtable_end, vtable_method, vtable_signal, vtable_start, vtable_writable_property,
    SD_BUS_ERROR_ACCESS_DENIED, SD_BUS_VTABLE_UNPRIVILEGED,
};
use crate::ibus_portal::bus::{
    append_ibus_lookup_table_variant, append_ibus_text_variant, read_ibus_text_variant,
    OwnedBusMessage, IC_INTERFACE, KEY_BACKSPACE, KEY_CAPS_LOCK, SERVICE_INTERFACE,
};
use crate::ibus_portal::context::IbusContext;
use crate::ibus_portal::ibus;
use crate::ui::x11_popup::CaretRect;

static IC_VTABLE: [sd_bus_vtable; 31] = [
    vtable_start(0),
    vtable_writable_property(
        b"ContentType\0",
        b"(uu)\0",
        IbusContext::get_content_type_prop,
        IbusContext::set_content_type_prop,
        0,
    ),
    vtable_writable_property(
        b"ClientCommitPreedit\0",
        b"(b)\0",
        IbusContext::get_client_commit_preedit_prop,
        IbusContext::set_client_commit_preedit_prop,
        0,
    ),
    vtable_method(
        b"ProcessKeyEvent\0",
        b"uuu\0",
        b"b\0",
        IbusContext::on_process_key_event,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"FocusIn\0",
        b"\0",
        b"\0",
        IbusContext::on_focus_in_call,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"FocusOut\0",
        b"\0",
        b"\0",
        IbusContext::on_focus_out_call,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"Reset\0",
        b"\0",
        b"\0",
        IbusContext::on_reset_call,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetCursorLocation\0",
        b"iiii\0",
        b"\0",
        IbusContext::on_set_cursor_location,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetCursorLocationRelative\0",
        b"iiii\0",
        b"\0",
        IbusContext::on_set_cursor_location_relative,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetCapabilities\0",
        b"u\0",
        b"\0",
        IbusContext::on_set_capabilities,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetContentType\0",
        b"uu\0",
        b"\0",
        IbusContext::on_set_content_type,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetSurroundingText\0",
        b"vuu\0",
        b"\0",
        IbusContext::on_set_surrounding_text,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"PropertyActivate\0",
        b"su\0",
        b"\0",
        IbusContext::on_property_activate,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_method(
        b"SetEngine\0",
        b"s\0",
        b"\0",
        IbusContext::on_set_engine,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_signal(b"CommitText\0", b"v\0", 0),
    vtable_signal(b"UpdatePreeditText\0", b"vub\0", 0),
    vtable_signal(b"UpdatePreeditTextWithMode\0", b"vubu\0", 0),
    vtable_signal(b"ShowPreeditText\0", b"\0", 0),
    vtable_signal(b"HidePreeditText\0", b"\0", 0),
    vtable_signal(b"UpdateAuxiliaryText\0", b"vb\0", 0),
    vtable_signal(b"ShowAuxiliaryText\0", b"\0", 0),
    vtable_signal(b"HideAuxiliaryText\0", b"\0", 0),
    vtable_signal(b"UpdateLookupTable\0", b"vb\0", 0),
    vtable_signal(b"ShowLookupTable\0", b"\0", 0),
    vtable_signal(b"HideLookupTable\0", b"\0", 0),
    vtable_signal(b"RequireSurroundingText\0", b"\0", 0),
    vtable_signal(b"DeleteSurroundingText\0", b"iu\0", 0),
    vtable_signal(b"ForwardKeyEvent\0", b"uuu\0", 0),
    vtable_signal(b"Enabled\0", b"\0", 0),
    vtable_signal(b"Disabled\0", b"\0", 0),
    vtable_end(),
];

static SERVICE_VTABLE: [sd_bus_vtable; 3] = [
    vtable_start(0),
    vtable_method(
        b"Destroy\0",
        b"\0",
        b"\0",
        IbusContext::on_destroy,
        SD_BUS_VTABLE_UNPRIVILEGED,
    ),
    vtable_end(),
];

impl IbusContext {
    pub fn export_on_bus(self: &Rc<Self>, bus: *mut sd_bus) -> bool {
        let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
        let userdata = Rc::as_ptr(self) as *mut c_void;
        let mut ic_slot = ptr::null_mut();
        let mut service_slot = ptr::null_mut();

        self.state.borrow_mut().bus = bus;
        // SAFETY: `bus` is a valid live `sd_bus*`, `IC_VTABLE` is `'static`, and `userdata`
        // points to `self` which calls `unexport()` before being dropped.
        let r = unsafe {
            sd_bus_add_object_vtable(
                bus,
                &mut ic_slot,
                path_c.as_ptr(),
                IC_INTERFACE.as_ptr() as *const c_char,
                IC_VTABLE.as_ptr(),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to add IBus InputContext vtable {}: {}",
                self.object_path,
                libc_sys::strerror_string(-r)
            );
            self.unexport();
            return false;
        }
        self.state.borrow_mut().ic_slot = ic_slot;

        // SAFETY: Same invariants as `IC_VTABLE` registration above.
        let r = unsafe {
            sd_bus_add_object_vtable(
                bus,
                &mut service_slot,
                path_c.as_ptr(),
                SERVICE_INTERFACE.as_ptr() as *const c_char,
                SERVICE_VTABLE.as_ptr(),
                userdata,
            )
        };
        if r < 0 {
            eprintln!(
                "sebtype-im: failed to add IBus Service vtable {}: {}",
                self.object_path,
                libc_sys::strerror_string(-r)
            );
            self.unexport();
            return false;
        }
        self.state.borrow_mut().service_slot = service_slot;
        true
    }

    pub fn unexport(&self) {
        let mut st = self.state.borrow_mut();
        // SAFETY: `service_slot` and `ic_slot` are owned `sd_bus_slot*` handles or null.
        unsafe {
            systemd::unref_bus_slot(&mut st.service_slot);
            systemd::unref_bus_slot(&mut st.ic_slot);
        }
        st.bus = ptr::null_mut();
    }

    fn new_context_signal(&self, member: &[u8]) -> Option<OwnedBusMessage> {
        let bus = self.state.borrow().bus;
        if bus.is_null() || self.sender.is_empty() {
            return None;
        }
        let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
        let sender_c = CString::new(self.sender.as_str()).unwrap_or_default();
        let mut raw_sig: *mut sd_bus_message = ptr::null_mut();
        // SAFETY: `bus` is non-null and live; `path_c`, `IC_INTERFACE`, and `member` are NUL-terminated.
        if unsafe {
            sd_bus_message_new_signal(
                bus,
                &mut raw_sig,
                path_c.as_ptr(),
                IC_INTERFACE.as_ptr() as *const c_char,
                member.as_ptr() as *const c_char,
            )
        } < 0
        {
            return None;
        }
        // SAFETY: `raw_sig` was just allocated by `sd_bus_message_new_signal`.
        let sig = unsafe { OwnedBusMessage::from_raw(raw_sig) }?;
        // SAFETY: `sig.as_ptr()` and `sender_c` are valid.
        if unsafe { sd_bus_message_set_destination(sig.as_ptr(), sender_c.as_ptr()) } < 0 {
            return None;
        }
        Some(sig)
    }

    pub(crate) fn emit_simple_signal(&self, member: &[u8]) {
        let bus = self.state.borrow().bus;
        let Some(sig) = self.new_context_signal(member) else {
            return;
        };
        // SAFETY: `bus` is live and `sig` is an owned signal message ready to send.
        unsafe {
            sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
        }
    }

    unsafe fn check_owner(&self, m: *mut sd_bus_message, ret_error: *mut sd_bus_error) -> c_int {
        // SAFETY: `m` is null or a valid incoming `sd_bus_message*`; `ret_error` is a valid out-param.
        unsafe {
            let caller = if m.is_null() {
                ptr::null()
            } else {
                sd_bus_message_get_sender(m)
            };
            let matches = !caller.is_null()
                && !self.sender.is_empty()
                && CStr::from_ptr(caller).to_bytes() == self.sender.as_bytes();
            if !matches {
                let path_c = CString::new(self.object_path.as_str()).unwrap_or_default();
                return sd_bus_error_setf(
                    ret_error,
                    SD_BUS_ERROR_ACCESS_DENIED.as_ptr() as *const c_char,
                    b"InputContext %s belongs to another D-Bus connection\0".as_ptr()
                        as *const c_char,
                    path_c.as_ptr(),
                );
            }
            0
        }
    }

    pub(crate) fn emit_commit_text(&self, text: &str) {
        let bus = self.state.borrow().bus;
        let Some(sig) = self.new_context_signal(b"CommitText\0") else {
            return;
        };
        // SAFETY: `bus` is live and `sig` is an owned signal message.
        unsafe {
            if append_ibus_text_variant(sig.as_ptr(), text, &[]) >= 0 {
                sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
            }
        }
    }

    pub(crate) fn emit_delete_surrounding_text(&self, offset: i32, nchars: u32) {
        let bus = self.state.borrow().bus;
        let Some(sig) = self.new_context_signal(b"DeleteSurroundingText\0") else {
            return;
        };
        // SAFETY: `bus` is live and `sig` is an owned signal message matching signature `"iu"`.
        unsafe {
            if sd_bus_message_append(
                sig.as_ptr(),
                b"iu\0".as_ptr() as *const c_char,
                offset,
                nchars,
            ) >= 0
            {
                sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
            }
        }
    }

    pub(crate) fn emit_preedit(&self, data: ibus::PreeditData) {
        let (bus, was_visible, client_commit) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.preedit_visible;
            st.preedit_visible = data.visible;
            st.last_preedit = data.clone();
            (st.bus, was, st.client_commit_preedit)
        };
        let sig_name: &[u8] = if client_commit {
            b"UpdatePreeditTextWithMode\0"
        } else {
            b"UpdatePreeditText\0"
        };
        if let Some(sig) = self.new_context_signal(sig_name) {
            // SAFETY: `bus` is live and `sig` is an owned signal message.
            unsafe {
                let mut r = append_ibus_text_variant(sig.as_ptr(), &data.text, &data.attrs);
                let vis: c_int = if data.visible { 1 } else { 0 };
                if r >= 0 {
                    if client_commit {
                        r = sd_bus_message_append(
                            sig.as_ptr(),
                            b"ubu\0".as_ptr() as *const c_char,
                            data.cursor_pos,
                            vis,
                            ibus::PREEDIT_COMMIT,
                        );
                    } else {
                        r = sd_bus_message_append(
                            sig.as_ptr(),
                            b"ub\0".as_ptr() as *const c_char,
                            data.cursor_pos,
                            vis,
                        );
                    }
                }
                if r >= 0 {
                    sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
                }
            }
        }
        if data.visible && !was_visible {
            self.emit_simple_signal(b"ShowPreeditText\0");
        } else if !data.visible && was_visible {
            self.emit_simple_signal(b"HidePreeditText\0");
        }
    }

    pub(crate) fn hide_client_preedit(&self) {
        let should = {
            let st = self.state.borrow();
            st.preedit_visible || !st.last_preedit.text.is_empty()
        };
        if should {
            self.emit_preedit(ibus::PreeditData::default());
        }
    }

    pub(crate) fn emit_lookup_table(&self, page: &Page) {
        let (bus, was_visible) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.lookup_visible;
            st.lookup_visible = true;
            (st.bus, was)
        };
        let page_size = self
            .portal
            .upgrade()
            .map(|p| p.app().with_core(|c| c.settings().page_size.max(1) as u32))
            .unwrap_or(6);
        if let Some(sig) = self.new_context_signal(b"UpdateLookupTable\0") {
            // SAFETY: `bus` is live and `sig` is an owned signal message.
            unsafe {
                let mut r = append_ibus_lookup_table_variant(sig.as_ptr(), page, page_size);
                let vis: c_int = 1;
                if r >= 0 {
                    r = sd_bus_message_append_basic(
                        sig.as_ptr(),
                        b'b' as c_char,
                        (&vis as *const c_int) as *const c_void,
                    );
                }
                if r >= 0 {
                    sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
                }
            }
        }
        if !was_visible {
            self.emit_simple_signal(b"ShowLookupTable\0");
        }
    }

    pub(crate) fn hide_lookup_table(&self) {
        let should = {
            let mut st = self.state.borrow_mut();
            if !st.lookup_visible || st.bus.is_null() {
                false
            } else {
                st.lookup_visible = false;
                true
            }
        };
        if should {
            self.emit_simple_signal(b"HideLookupTable\0");
        }
    }

    pub(crate) fn emit_auxiliary_text(&self, text: &str) {
        let (bus, was_visible) = {
            let mut st = self.state.borrow_mut();
            if st.bus.is_null() {
                return;
            }
            let was = st.aux_visible;
            st.last_aux = text.to_string();
            st.aux_visible = true;
            (st.bus, was)
        };
        if let Some(sig) = self.new_context_signal(b"UpdateAuxiliaryText\0") {
            // SAFETY: `bus` is live and `sig` is an owned signal message.
            unsafe {
                let mut r = append_ibus_text_variant(sig.as_ptr(), text, &[]);
                let vis: c_int = 1;
                if r >= 0 {
                    r = sd_bus_message_append_basic(
                        sig.as_ptr(),
                        b'b' as c_char,
                        (&vis as *const c_int) as *const c_void,
                    );
                }
                if r >= 0 {
                    sd_bus_send(bus, sig.as_ptr(), ptr::null_mut());
                }
            }
        }
        if !was_visible {
            self.emit_simple_signal(b"ShowAuxiliaryText\0");
        }
    }

    pub(crate) fn hide_auxiliary_text(&self) {
        let should = {
            let mut st = self.state.borrow_mut();
            if !st.aux_visible || st.bus.is_null() {
                false
            } else {
                st.aux_visible = false;
                st.last_aux.clear();
                true
            }
        };
        if should {
            self.emit_simple_signal(b"HideAuxiliaryText\0");
        }
    }

    unsafe extern "C" fn on_process_key_event(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `sd_bus_add_object_vtable`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let (mut keyval, mut keycode, mut state) = (0u32, 0u32, 0u32);
        // SAFETY: `m` has method signature `"uuu"` per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"uuu\0".as_ptr() as *const c_char,
                &mut keyval,
                &mut keycode,
                &mut state,
            )
        };
        if r < 0 {
            return r;
        }

        let policy = this.state.borrow().policy;
        if policy.bypass_ime {
            let taken: c_int = 0;
            // SAFETY: Replying with `"b"` matching `IC_VTABLE`.
            return unsafe {
                sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, taken)
            };
        }

        let Some(portal) = this.portal.upgrade() else {
            // SAFETY: Replying with `"b"` matching `IC_VTABLE`.
            return unsafe {
                sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, 0i32)
            };
        };
        let Some(ctx_rc) = portal.get_context(this.id) else {
            // SAFETY: Replying with `"b"` matching `IC_VTABLE`.
            return unsafe {
                sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, 0i32)
            };
        };
        if !this.is_focused_in(&portal) {
            portal.focus_context(&ctx_rc);
        }

        let app = portal.app();
        app.with_core_mut(|c| {
            if c.field() != policy.field || c.field_learning() != policy.learning {
                c.set_field(policy.field, policy.learning);
            }
        });

        let k = ibus::key_from_ibus(keyval, state);
        let lang_before = app.with_core(|c| c.language());
        let (has_surr, caps, has_pushed, surr_text, surr_cur, surr_anch) = {
            let st = this.state.borrow();
            (
                st.has_surrounding,
                st.capabilities,
                st.has_pushed_context,
                st.surrounding_text.clone(),
                st.surrounding_cursor,
                st.surrounding_anchor,
            )
        };
        if k.sym == KEY_BACKSPACE
            && (k.mods & modifier::CTRL) != 0
            && !k.release
            && has_surr
            && (caps & ibus::CAP_SURROUNDING_TEXT) != 0
        {
            let byte_off = ibus::utf8_byte_offset_for_code_points(&surr_text, surr_cur as usize);
            this.invalidate_pushed_context();
            app.with_core_mut(|c| c.set_context(&surr_text[..byte_off], "", surr_anch != surr_cur));
        } else if !k.release && types_text(&k) && has_surr && !has_pushed {
            this.forward_surrounding_context(true);
        }
        if !k.release && !is_modifier(k.sym) {
            this.invalidate_pushed_context();
        }

        let sink: Rc<dyn FrontendSink> = ctx_rc.clone() as Rc<dyn FrontendSink>;
        let taken_bool = app.process_key(&k, Some(&sink));
        let lang_after = app.with_core(|c| c.language());
        if lang_after != lang_before {
            this.invalidate_pushed_context();
            this.forward_surrounding_context(false);
        } else if !k.release && !is_modifier(k.sym) && k.sym != KEY_CAPS_LOCK && !taken_bool {
            let mut st = this.state.borrow_mut();
            st.surrounding_text.clear();
            st.surrounding_cursor = 0;
            st.surrounding_anchor = 0;
            st.has_surrounding = false;
        }
        let taken: c_int = if taken_bool { 1 } else { 0 };
        // SAFETY: Replying with `"b"` matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"b\0".as_ptr() as *const c_char, taken) }
    }

    unsafe extern "C" fn on_focus_in_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                portal.focus_context(&ctx_rc);
            }
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_focus_out_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                portal.unfocus_context(&ctx_rc);
            }
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_reset_call(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        if let Some(portal) = this.portal.upgrade() {
            if let Some(ctx_rc) = portal.get_context(this.id) {
                ctx_rc.on_reset();
            }
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_cursor_location(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
        // SAFETY: `m` has method signature `"iiii"` per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"iiii\0".as_ptr() as *const c_char,
                &mut x,
                &mut y,
                &mut w,
                &mut h,
            )
        };
        if r < 0 {
            return r;
        }
        {
            let mut st = this.state.borrow_mut();
            st.cursor_x = x;
            st.cursor_y = y;
            st.cursor_w = w;
            st.cursor_h = h;
            st.has_cursor = true;
        }
        if let Some(portal) = this.portal.upgrade() {
            if this.is_focused_in(&portal) {
                if let Some(popup) = portal.app().popup_controller() {
                    popup.reposition_x11(CaretRect {
                        x,
                        y,
                        w,
                        h,
                        valid: true,
                    });
                }
            }
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_cursor_location_relative(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
        // SAFETY: `m` has method signature `"iiii"` per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"iiii\0".as_ptr() as *const c_char,
                &mut x,
                &mut y,
                &mut w,
                &mut h,
            )
        };
        if r < 0 {
            return r;
        }
        this.state.borrow_mut().has_cursor = false;
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_capabilities(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let mut caps: u32 = 0;
        // SAFETY: `m` has method signature `"u"` per `IC_VTABLE`.
        let r = unsafe { sd_bus_message_read(m, b"u\0".as_ptr() as *const c_char, &mut caps) };
        if r < 0 {
            return r;
        }
        this.state.borrow_mut().capabilities = caps;
        this.maybe_request_surrounding_text();
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_content_type(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let (mut purpose, mut hints) = (0u32, 0u32);
        // SAFETY: `m` has method signature `"uu"` per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"uu\0".as_ptr() as *const c_char,
                &mut purpose,
                &mut hints,
            )
        };
        if r < 0 {
            return r;
        }
        this.on_content_type(purpose, hints);
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_surrounding_text(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        // SAFETY: `m` begins with variant `"v"` followed by `"uu"` per `IC_VTABLE`.
        let parsed = unsafe { read_ibus_text_variant(m) };
        let (mut cursor_pos, mut anchor_pos) = (0u32, 0u32);
        // SAFETY: Reading trailing `"uu"` fields per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"uu\0".as_ptr() as *const c_char,
                &mut cursor_pos,
                &mut anchor_pos,
            )
        };
        if r < 0 {
            return r;
        }
        if let Some(text) = parsed {
            this.on_surrounding_text(text, cursor_pos, anchor_pos);
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_property_activate(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let mut name: *const c_char = ptr::null();
        let mut state: u32 = 0;
        // SAFETY: `m` has method signature `"su"` per `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                m,
                b"su\0".as_ptr() as *const c_char,
                &mut name,
                &mut state,
            )
        };
        if r < 0 {
            return r;
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_set_engine(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `IC_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let mut name: *const c_char = ptr::null();
        // SAFETY: `m` has method signature `"s"` per `IC_VTABLE`.
        let r = unsafe { sd_bus_message_read(m, b"s\0".as_ptr() as *const c_char, &mut name) };
        if r < 0 {
            return r;
        }
        // SAFETY: Empty reply matching `IC_VTABLE`.
        unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) }
    }

    unsafe extern "C" fn on_destroy(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        ret_error: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata` is the live `IbusContext` registered with `SERVICE_VTABLE`.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `m` and `ret_error` are valid `sd-bus` callback arguments.
        let r = unsafe { this.check_owner(m, ret_error) };
        if r < 0 {
            return r;
        }
        let id = this.id;
        let portal = this.portal.upgrade();
        // SAFETY: Empty reply matching `SERVICE_VTABLE`.
        let r = unsafe { sd_bus_reply_method_return(m, b"\0".as_ptr() as *const c_char) };
        if let Some(p) = portal {
            p.schedule_destroy_context(id);
        }
        r
    }

    unsafe extern "C" fn get_content_type_prop(
        b: *mut sd_bus,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        reply: *mut sd_bus_message,
        userdata: *mut c_void,
        err: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata`, `b`, `reply`, and `err` are valid `sd-bus` property callback args.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `sd_bus_get_current_message` borrows the currently dispatched message.
        let r = unsafe { this.check_owner(sd_bus_get_current_message(b), err) };
        if r < 0 {
            return r;
        }
        let (purpose, hints) = {
            let st = this.state.borrow();
            (st.purpose, st.hints)
        };
        // SAFETY: Appending `"(uu)"` matching `ContentType` property signature in `IC_VTABLE`.
        unsafe {
            sd_bus_message_append(reply, b"(uu)\0".as_ptr() as *const c_char, purpose, hints)
        }
    }

    unsafe extern "C" fn set_content_type_prop(
        b: *mut sd_bus,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        val: *mut sd_bus_message,
        userdata: *mut c_void,
        err: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata`, `b`, `val`, and `err` are valid `sd-bus` property callback args.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `sd_bus_get_current_message` borrows the currently dispatched message.
        let r = unsafe { this.check_owner(sd_bus_get_current_message(b), err) };
        if r < 0 {
            return r;
        }
        let (mut purpose, mut hints) = (0u32, 0u32);
        // SAFETY: Reading `"(uu)"` matching `ContentType` property signature in `IC_VTABLE`.
        let r = unsafe {
            sd_bus_message_read(
                val,
                b"(uu)\0".as_ptr() as *const c_char,
                &mut purpose,
                &mut hints,
            )
        };
        if r < 0 {
            return r;
        }
        this.on_content_type(purpose, hints);
        0
    }

    unsafe extern "C" fn get_client_commit_preedit_prop(
        b: *mut sd_bus,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        reply: *mut sd_bus_message,
        userdata: *mut c_void,
        err: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata`, `b`, `reply`, and `err` are valid `sd-bus` property callback args.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `sd_bus_get_current_message` borrows the currently dispatched message.
        let r = unsafe { this.check_owner(sd_bus_get_current_message(b), err) };
        if r < 0 {
            return r;
        }
        let bval: c_int = if this.state.borrow().client_commit_preedit {
            1
        } else {
            0
        };
        // SAFETY: Appending `"(b)"` matching `ClientCommitPreedit` property signature.
        unsafe { sd_bus_message_append(reply, b"(b)\0".as_ptr() as *const c_char, bval) }
    }

    unsafe extern "C" fn set_client_commit_preedit_prop(
        b: *mut sd_bus,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        val: *mut sd_bus_message,
        userdata: *mut c_void,
        err: *mut sd_bus_error,
    ) -> c_int {
        // SAFETY: `userdata`, `b`, `val`, and `err` are valid `sd-bus` property callback args.
        let this = unsafe { &*(userdata as *const Self) };
        // SAFETY: `sd_bus_get_current_message` borrows the currently dispatched message.
        let r = unsafe { this.check_owner(sd_bus_get_current_message(b), err) };
        if r < 0 {
            return r;
        }
        let mut bval: c_int = 0;
        // SAFETY: Reading `"(b)"` matching `ClientCommitPreedit` property signature.
        let r = unsafe {
            sd_bus_message_read(val, b"(b)\0".as_ptr() as *const c_char, &mut bval)
        };
        if r < 0 {
            return r;
        }
        this.state.borrow_mut().client_commit_preedit = bval != 0;
        0
    }
}
