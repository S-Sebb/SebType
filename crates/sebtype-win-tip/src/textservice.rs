// SebType on Windows: the text service's life in an app: activation, focus, language profiles,
// keys, display attributes, DrawQueue, replay, readiness/refresh timers, and server IPC.
// Port of windows/src/tip/textservice.cpp and windows/src/tip/tip.h. Apache-2.0, SebType.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;

use sebtype_core::{
    is_modifier, modifier, not_ready_icon, not_ready_notice, types_text, ExpandedKeyKind, Key,
    Lang, MenuItem, Preedit, Readiness, EXPANDED_FETCH_COUNT, LIST_WAIT,
};
use sebtype_win_server::pipe::Guarded;
use sebtype_win_server::protocol::{left_in_field, DrawQueue, Op, Reply, Request};

use crate::candidate_window::CandidateWindow;
use crate::com::*;
use crate::dll::{dll_instance, DLL_REFS};
use crate::edit_session::{edit_session, edit_session_sync};
use crate::guids::*;
use crate::langbar::LangBarButton;
use crate::win32::*;

const K_MAX_SURROUNDING_UNITS: LONG = 256;
const K_REPLAY_NEXT: UINT = WM_APP;
const K_REPLAY_AFTER: UINT = WM_APP + 1;

// --- Keys: Windows virtual keys -> X11 keysyms ---

fn special_vk(vk: u32, extended: bool, scan: u32) -> u32 {
    match vk {
        VK_BACK => 0xff08,
        VK_TAB => 0xff09,
        VK_RETURN => {
            if extended {
                0xff8d
            } else {
                0xff0d
            }
        }
        VK_ESCAPE => 0xff1b,
        VK_SPACE => 0x20,
        VK_DELETE => 0xffff,
        VK_HOME => 0xff50,
        VK_LEFT => 0xff51,
        VK_UP => 0xff52,
        VK_RIGHT => 0xff53,
        VK_DOWN => 0xff54,
        VK_PRIOR => 0xff55,
        VK_NEXT => 0xff56,
        VK_END => 0xff57,
        VK_INSERT => 0xff63,
        VK_SHIFT => {
            if unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) } == VK_RSHIFT {
                0xffe2
            } else {
                0xffe1
            }
        }
        VK_LSHIFT => 0xffe1,
        VK_RSHIFT => 0xffe2,
        VK_CONTROL => {
            if extended {
                0xffe4
            } else {
                0xffe3
            }
        }
        VK_LCONTROL => 0xffe3,
        VK_RCONTROL => 0xffe4,
        VK_MENU => {
            if extended {
                0xffea
            } else {
                0xffe9
            }
        }
        VK_LMENU => 0xffe9,
        VK_RMENU => 0xffea,
        VK_CAPITAL => 0xffe5,
        VK_LWIN => 0xffeb,
        VK_RWIN => 0xffec,
        VK_MULTIPLY => 0xffaa,
        VK_ADD => 0xffab,
        VK_SUBTRACT => 0xffad,
        VK_DECIMAL => 0xffae,
        VK_DIVIDE => 0xffaf,
        v if (VK_NUMPAD0..=VK_NUMPAD9).contains(&v) => 0xffb0 + (v - VK_NUMPAD0),
        v if (VK_F1..=VK_F24).contains(&v) => 0xffbe + (v - VK_F1),
        _ => 0,
    }
}

fn own_mod(sym: u32) -> u32 {
    match sym {
        0xffe1 | 0xffe2 => modifier::SHIFT,
        0xffe3 | 0xffe4 => modifier::CTRL,
        0xffe9 | 0xffea => modifier::ALT,
        0xffeb | 0xffec => modifier::SUPER,
        _ => 0,
    }
}

fn any_mouse_or_win_held(state: &[u8; 256]) -> bool {
    const VKS: [usize; 7] = [
        VK_LBUTTON,
        VK_RBUTTON,
        VK_MBUTTON,
        VK_XBUTTON1,
        VK_XBUTTON2,
        VK_LWIN as usize,
        VK_RWIN as usize,
    ];
    for vk in VKS {
        if (state[vk] & 0x80) != 0 || unsafe { GetAsyncKeyState(vk as i32) } < 0 {
            return true;
        }
    }
    false
}

fn not_ready(icon: &str) -> bool {
    icon.ends_with("-wait") || icon.ends_with("-off")
}

fn is_latin_icon(icon: &str) -> bool {
    icon == "en" || icon.ends_with("-a") || icon.ends_with("-caps")
}

fn same_preedit(a: &Preedit, b: &Preedit) -> bool {
    a.cursor == b.cursor && a.segments == b.segments
}

// --- Display Attributes (ITfDisplayAttributeInfo + IEnumTfDisplayAttributeInfo) ---

#[repr(C)]
struct AttributeInfo {
    vtbl: *const ITfDisplayAttributeInfoVtbl,
    refs: AtomicI32,
    guid: Guid,
    name: &'static str,
    attr: TfDisplayAttribute,
}

static ATTR_INFO_VTBL: ITfDisplayAttributeInfoVtbl = ITfDisplayAttributeInfoVtbl {
    base: IUnknownVtbl {
        QueryInterface: ai_qi,
        AddRef: ai_addref,
        Release: ai_release,
    },
    GetGUID: ai_get_guid,
    GetDescription: ai_get_desc,
    GetAttributeInfo: ai_get_attr,
    SetAttributeInfo: ai_set_attr,
    Reset: ai_reset,
};

impl AttributeInfo {
    fn new_com(guid: Guid, name: &'static str, line: i32, bold: bool) -> *mut c_void {
        let attr = TfDisplayAttribute {
            ls_style: line,
            f_bold_line: if bold { 1 } else { 0 },
            b_attr: if bold {
                TF_ATTR_TARGET_CONVERTED
            } else {
                TF_ATTR_INPUT
            },
            ..TfDisplayAttribute::default()
        };
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl: &ATTR_INFO_VTBL,
            refs: AtomicI32::new(1),
            guid,
            name,
            attr,
        })) as *mut c_void
    }
}

fn attribute_info(i: i32) -> *mut c_void {
    match i {
        0 => AttributeInfo::new_com(K_ATTR_INPUT, "SebType input", TF_LS_DOT, false),
        1 => AttributeInfo::new_com(K_ATTR_TARGET, "SebType converted", TF_LS_SOLID, true),
        _ => ptr::null_mut(),
    }
}

unsafe extern "system" fn ai_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_ITF_DISPLAY_ATTRIBUTE_INFO {
        *out = this;
        ai_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ai_addref(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeInfo);
    (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}
unsafe extern "system" fn ai_release(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeInfo);
    let n = s.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        drop(Box::from_raw(this as *mut AttributeInfo));
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    n as ULONG
}
unsafe extern "system" fn ai_get_guid(this: *mut c_void, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = (*(this as *const AttributeInfo)).guid;
    S_OK
}
unsafe extern "system" fn ai_get_desc(this: *mut c_void, out: *mut BSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = to_wide_str((*(this as *const AttributeInfo)).name);
    *out = SysAllocString(w.as_ptr());
    if (*out).is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}
unsafe extern "system" fn ai_get_attr(
    this: *mut c_void,
    out: *mut TfDisplayAttribute,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = (*(this as *const AttributeInfo)).attr;
    S_OK
}
unsafe extern "system" fn ai_set_attr(
    _this: *mut c_void,
    _attr: *const TfDisplayAttribute,
) -> HRESULT {
    E_NOTIMPL
}
unsafe extern "system" fn ai_reset(_this: *mut c_void) -> HRESULT {
    S_OK
}

#[repr(C)]
struct AttributeEnum {
    vtbl: *const IEnumTfDisplayAttributeInfoVtbl,
    refs: AtomicI32,
    next: Cell<i32>,
}

static ATTR_ENUM_VTBL: IEnumTfDisplayAttributeInfoVtbl = IEnumTfDisplayAttributeInfoVtbl {
    base: IUnknownVtbl {
        QueryInterface: ae_qi,
        AddRef: ae_addref,
        Release: ae_release,
    },
    Clone: ae_clone,
    Next: ae_next,
    Reset: ae_reset,
    Skip: ae_skip,
};

impl AttributeEnum {
    fn new_com(next: i32) -> *mut c_void {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl: &ATTR_ENUM_VTBL,
            refs: AtomicI32::new(1),
            next: Cell::new(next),
        })) as *mut c_void
    }
}

unsafe extern "system" fn ae_qi(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let id = *riid;
    if id == IID_IUNKNOWN || id == IID_IENUM_TF_DISPLAY_ATTRIBUTE_INFO {
        *out = this;
        ae_addref(this);
        S_OK
    } else {
        *out = ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn ae_addref(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeEnum);
    (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
}
unsafe extern "system" fn ae_release(this: *mut c_void) -> ULONG {
    let s = &*(this as *const AttributeEnum);
    let n = s.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if n == 0 {
        drop(Box::from_raw(this as *mut AttributeEnum));
        DLL_REFS.fetch_sub(1, Ordering::SeqCst);
    }
    n as ULONG
}
unsafe extern "system" fn ae_clone(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = &*(this as *const AttributeEnum);
    *out = AttributeEnum::new_com(s.next.get());
    S_OK
}
unsafe extern "system" fn ae_next(
    this: *mut c_void,
    count: ULONG,
    out: *mut *mut c_void,
    fetched: *mut ULONG,
) -> HRESULT {
    let s = &*(this as *const AttributeEnum);
    let mut n = 0u32;
    while n < count {
        let cur = s.next.get();
        let item = attribute_info(cur);
        *out.add(n as usize) = item;
        if item.is_null() {
            break;
        }
        s.next.set(cur + 1);
        n += 1;
    }
    if !fetched.is_null() {
        *fetched = n;
    }
    if n == count {
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "system" fn ae_reset(this: *mut c_void) -> HRESULT {
    (*(this as *const AttributeEnum)).next.set(0);
    S_OK
}
unsafe extern "system" fn ae_skip(this: *mut c_void, count: ULONG) -> HRESULT {
    let s = &*(this as *const AttributeEnum);
    let n = s.next.get() + count as i32;
    s.next.set(n);
    if n <= 2 {
        S_OK
    } else {
        S_FALSE
    }
}

// --- Process-wide server pipe client & thread-local timer/hook state ---

static SERVER: OnceLock<Guarded> = OnceLock::new();
static ACTIVE_SERVICES: AtomicI32 = AtomicI32::new(0);

fn server() -> &'static Guarded {
    SERVER.get_or_init(|| Guarded::new(3000, 1000, 100, unsafe { GetCurrentProcessId() }))
}

fn close_idle_server_pipes() {
    if let Some(s) = SERVER.get() {
        s.close_idle();
    }
}

thread_local! {
    static WATCHING: Cell<*const TextService> = const { Cell::new(ptr::null()) };
    static REFRESHING: Cell<*const TextService> = const { Cell::new(ptr::null()) };
    static DRAW_WAITING: Cell<*const TextService> = const { Cell::new(ptr::null()) };
    static SHIFT_MOUSE_HOOK: Cell<HHOOK> = const { Cell::new(ptr::null_mut()) };
    static SHIFT_MOUSE_OWNER: Cell<*const TextService> = const { Cell::new(ptr::null()) };
}

unsafe extern "system" fn shift_mouse_proc(
    code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let hook = SHIFT_MOUSE_HOOK.with(|h| h.get());
    if code >= 0 {
        let owner = SHIFT_MOUSE_OWNER.with(|o| o.get());
        if !owner.is_null() {
            match w_param as UINT {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN | WM_NCXBUTTONDOWN
                | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    (*owner).cancel_pending_shift();
                }
                _ => {}
            }
        }
    }
    CallNextHookEx(hook, code, w_param, l_param)
}

unsafe extern "system" fn readiness_timer_proc(_: HWND, _: UINT, _: usize, _: DWORD) {
    let svc = WATCHING.with(|w| w.get());
    if !svc.is_null() {
        (*svc).poll_readiness();
    }
}

unsafe extern "system" fn refresh_timer_proc(_: HWND, _: UINT, _: usize, _: DWORD) {
    let svc = REFRESHING.with(|r| r.get());
    if !svc.is_null() {
        (*svc).refresh();
    }
}

unsafe extern "system" fn draw_timer_proc(_: HWND, _: UINT, _: usize, _: DWORD) {
    let svc = DRAW_WAITING.with(|d| d.get());
    if !svc.is_null() {
        (*svc).release_held();
    }
}

unsafe fn get_compartment(owner: *mut c_void, guid: &Guid) -> *mut ITfCompartment {
    if owner.is_null() {
        return ptr::null_mut();
    }
    let mut mgr_raw: *mut c_void = ptr::null_mut();
    let mut comp: *mut ITfCompartment = ptr::null_mut();
    if succeeded(IUnknown::query_interface(
        owner,
        &IID_ITF_COMPARTMENT_MGR,
        &mut mgr_raw,
    )) && !mgr_raw.is_null()
    {
        let mgr = mgr_raw as *mut ITfCompartmentMgr;
        ITfCompartmentMgr::get_compartment(mgr, guid, &mut comp);
        com_release(mgr);
    }
    comp
}

unsafe fn compartment_value(owner: *mut c_void, guid: &Guid, fallback: i32) -> i32 {
    let comp = get_compartment(owner, guid);
    if comp.is_null() {
        return fallback;
    }
    let mut v = Variant::default();
    VariantInit(&mut v);
    let val = if ITfCompartment::get_value(comp, &mut v) == S_OK && v.vt == VT_I4 {
        v.data.l_val
    } else {
        fallback
    };
    VariantClear(&mut v);
    com_release(comp);
    val
}

fn server_path() -> PathBuf {
    let mut buf = [0u16; MAX_PATH];
    let len = unsafe { GetModuleFileNameW(dll_instance(), buf.as_mut_ptr(), MAX_PATH as DWORD) };
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
    let dir = path.parent().unwrap_or(path.as_path());
    let here = dir.join("sebtype-server.exe");
    if here.exists() {
        here
    } else {
        dir.parent()
            .unwrap_or(dir)
            .join("sebtype-server.exe")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputField {
    Unknown,
    Text,
    Private,
    Password,
}

#[derive(Clone, Copy, Default)]
struct Tested {
    w_param: WPARAM,
    release: bool,
    eaten: bool,
    pending: bool,
}

#[derive(Clone, Copy)]
struct Held {
    w_param: WPARAM,
    l_param: LPARAM,
    state: [u8; 256],
    own: bool,
}

// --- TextService (7 COM interfaces) ---

#[repr(C)]
pub struct TextService {
    // 7 COM interface vtable pointers at offsets 0..6 * sizeof(usize).
    vtbl_tip: *const ITfTextInputProcessorExVtbl,
    vtbl_thread_mgr_sink: *const ITfThreadMgrEventSinkVtbl,
    vtbl_key_sink: *const ITfKeyEventSinkVtbl,
    vtbl_comp_sink: *const ITfCompositionSinkVtbl,
    vtbl_attr_provider: *const ITfDisplayAttributeProviderVtbl,
    vtbl_profile_sink: *const ITfInputProcessorProfileActivationSinkVtbl,
    vtbl_compart_sink: *const ITfCompartmentEventSinkVtbl,

    refs: AtomicI32,
    thread_mgr: Cell<*mut ITfThreadMgr>,
    client_id: Cell<DWORD>,
    thread_mgr_cookie: Cell<DWORD>,
    activation_cookie: Cell<DWORD>,
    open_cookie: Cell<DWORD>,
    composition: Cell<*mut ITfComposition>,
    context: Cell<*mut ITfContext>,
    field: Cell<InputField>,
    attr_input: Cell<DWORD>,
    attr_target: Cell<DWORD>,
    lang: Cell<Lang>,
    reply: RefCell<Reply>,
    leaving: Cell<bool>,
    foreground: Cell<bool>,
    shift_focus: Cell<HWND>,
    shift_interrupted: Cell<bool>,
    pinyin_row: Cell<bool>,
    caret: Cell<Rect>,
    tested: Cell<Tested>,
    window: Cell<*mut CandidateWindow>,
    button: Cell<*mut LangBarButton>,
    server_started: Cell<u64>,
    held: RefCell<Vec<Held>>,
    replayed: RefCell<Vec<Held>>,
    held_for: Cell<HWND>,
    replay_window: Cell<HWND>,
    real_state: RefCell<[u8; 256]>,
    settling: Cell<bool>,
    settle_own: Cell<bool>,
    committed: RefCell<Vec<u16>>,
    rejected: Cell<bool>,
    replaying: Cell<bool>,
    replay_own: Cell<bool>,
    warned: Cell<bool>,
    poll: Cell<usize>,
    refresh_timer: Cell<usize>,
    refresh_until: Cell<u64>,
    list_waiting: Cell<bool>,
    list_wait_since: Cell<u64>,
    draw_queue: RefCell<DrawQueue<Held>>,
    draw_gen: Cell<u32>,
    draw_timer: Cell<usize>,
    draw_context: Cell<*mut ITfContext>,
}

const PTR_SIZE: usize = std::mem::size_of::<usize>();
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_thread_mgr_sink) == PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_key_sink) == 2 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_comp_sink) == 3 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_attr_provider) == 4 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_profile_sink) == 5 * PTR_SIZE);
const _: () = assert!(std::mem::offset_of!(TextService, vtbl_compart_sink) == 6 * PTR_SIZE);

impl TextService {
    pub fn new_com() -> *mut Self {
        DLL_REFS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl_tip: &TS_TIP_VTBL,
            vtbl_thread_mgr_sink: &TS_TM_SINK_VTBL,
            vtbl_key_sink: &TS_KEY_SINK_VTBL,
            vtbl_comp_sink: &TS_COMP_SINK_VTBL,
            vtbl_attr_provider: &TS_ATTR_PROV_VTBL,
            vtbl_profile_sink: &TS_PROFILE_SINK_VTBL,
            vtbl_compart_sink: &TS_COMPART_SINK_VTBL,
            refs: AtomicI32::new(1),
            thread_mgr: Cell::new(ptr::null_mut()),
            client_id: Cell::new(TF_CLIENTID_NULL),
            thread_mgr_cookie: Cell::new(TF_INVALID_COOKIE),
            activation_cookie: Cell::new(TF_INVALID_COOKIE),
            open_cookie: Cell::new(TF_INVALID_COOKIE),
            composition: Cell::new(ptr::null_mut()),
            context: Cell::new(ptr::null_mut()),
            field: Cell::new(InputField::Unknown),
            attr_input: Cell::new(TF_INVALID_GUIDATOM),
            attr_target: Cell::new(TF_INVALID_GUIDATOM),
            lang: Cell::new(Lang::Chinese),
            reply: RefCell::new(Reply::default()),
            leaving: Cell::new(false),
            foreground: Cell::new(true),
            shift_focus: Cell::new(ptr::null_mut()),
            shift_interrupted: Cell::new(false),
            pinyin_row: Cell::new(true),
            caret: Cell::new(Rect::default()),
            tested: Cell::new(Tested::default()),
            window: Cell::new(ptr::null_mut()),
            button: Cell::new(ptr::null_mut()),
            server_started: Cell::new(0),
            held: RefCell::new(Vec::new()),
            replayed: RefCell::new(Vec::new()),
            held_for: Cell::new(ptr::null_mut()),
            replay_window: Cell::new(ptr::null_mut()),
            real_state: RefCell::new([0u8; 256]),
            settling: Cell::new(false),
            settle_own: Cell::new(false),
            committed: RefCell::new(Vec::new()),
            rejected: Cell::new(false),
            replaying: Cell::new(false),
            replay_own: Cell::new(false),
            warned: Cell::new(false),
            poll: Cell::new(0),
            refresh_timer: Cell::new(0),
            refresh_until: Cell::new(0),
            list_waiting: Cell::new(false),
            list_wait_since: Cell::new(0),
            draw_queue: RefCell::new(DrawQueue::default()),
            draw_gen: Cell::new(0),
            draw_timer: Cell::new(0),
            draw_context: Cell::new(ptr::null_mut()),
        }))
    }

    unsafe fn from_slot<'a>(this: *mut c_void, slot: usize) -> &'a Self {
        &*((this as *const u8).sub(slot * PTR_SIZE) as *const Self)
    }

    pub fn add_ref(&self) -> ULONG {
        (self.refs.fetch_add(1, Ordering::SeqCst) + 1) as ULONG
    }

    pub unsafe fn release(&self) -> ULONG {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        let n = prev - 1;
        if n == 0 {
            self.disarm_shift_hook();
            let btn = self.button.replace(ptr::null_mut());
            if !btn.is_null() {
                (*btn).detach();
                (*btn).release();
            }
            let tm = self.thread_mgr.replace(ptr::null_mut());
            if !tm.is_null() {
                com_release(tm);
                if ACTIVE_SERVICES.fetch_sub(1, Ordering::SeqCst) == 1 {
                    close_idle_server_pipes();
                }
            } else if ACTIVE_SERVICES.load(Ordering::SeqCst) == 0 {
                close_idle_server_pipes();
            }
            let win = self.window.replace(ptr::null_mut());
            if !win.is_null() {
                drop(Box::from_raw(win));
            }
            drop(Box::from_raw(self as *const Self as *mut Self));
            DLL_REFS.fetch_sub(1, Ordering::SeqCst);
        }
        n as ULONG
    }

    pub unsafe fn query_interface(&self, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_INVALIDARG;
        }
        let id = *riid;
        if id == IID_IUNKNOWN
            || id == IID_ITF_TEXT_INPUT_PROCESSOR
            || id == IID_ITF_TEXT_INPUT_PROCESSOR_EX
        {
            *out = &self.vtbl_tip as *const _ as *mut c_void;
        } else if id == IID_ITF_THREAD_MGR_EVENT_SINK {
            *out = &self.vtbl_thread_mgr_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_KEY_EVENT_SINK {
            *out = &self.vtbl_key_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_COMPOSITION_SINK {
            *out = &self.vtbl_comp_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_DISPLAY_ATTRIBUTE_PROVIDER {
            *out = &self.vtbl_attr_provider as *const _ as *mut c_void;
        } else if id == IID_ITF_INPUT_PROCESSOR_PROFILE_ACTIVATION_SINK {
            *out = &self.vtbl_profile_sink as *const _ as *mut c_void;
        } else if id == IID_ITF_COMPARTMENT_EVENT_SINK {
            *out = &self.vtbl_compart_sink as *const _ as *mut c_void;
        } else {
            *out = ptr::null_mut();
            return E_NOINTERFACE;
        }
        self.add_ref();
        S_OK
    }

    // --- Accessors for edit.rs, langbar.rs, candidate_window.rs ---

    pub fn lang(&self) -> Lang {
        self.lang.get()
    }

    pub fn is_activated(&self) -> bool {
        !self.thread_mgr.get().is_null()
    }

    pub fn reply_lang(&self) -> Lang {
        self.reply.borrow().lang
    }

    pub fn reply_icon(&self) -> String {
        self.reply.borrow().icon.clone()
    }

    pub fn reply_menu(&self) -> Vec<MenuItem> {
        self.reply.borrow().menu.clone()
    }

    pub(crate) fn reply_clone(&self) -> Reply {
        self.reply.borrow().clone()
    }

    pub(crate) fn reply_preedit_clone(&self) -> Preedit {
        self.reply.borrow().preedit.clone()
    }

    pub(crate) fn reply_preedit_text(&self) -> String {
        let r = self.reply.borrow();
        let mut s = String::new();
        for seg in &r.preedit.segments {
            s.push_str(&seg.text);
        }
        s
    }

    pub(crate) fn reply_is_composing(&self) -> bool {
        let r = self.reply.borrow();
        !r.preedit.is_empty() || !r.page.is_empty() || !r.aux.is_empty()
    }

    pub(crate) fn take_reply_commit(&self) -> String {
        std::mem::take(&mut self.reply.borrow_mut().commit)
    }

    pub(crate) fn take_reply_notice_and_icon(&self) -> (String, String) {
        let mut r = self.reply.borrow_mut();
        let notice = std::mem::take(&mut r.notice);
        let icon = r.icon.clone();
        (notice, icon)
    }

    pub(crate) fn inline_preedit(&self) -> bool {
        self.reply.borrow().lang == Lang::Japanese || !self.pinyin_row.get()
    }

    pub(crate) fn client_id(&self) -> DWORD {
        self.client_id.get()
    }

    pub(crate) fn composition_ptr(&self) -> *mut ITfComposition {
        self.composition.get()
    }

    pub(crate) fn set_composition(&self, comp: *mut ITfComposition) {
        self.composition.set(comp);
    }

    pub(crate) fn take_composition(&self) -> *mut ITfComposition {
        self.composition.replace(ptr::null_mut())
    }

    pub(crate) fn context_ptr(&self) -> *mut ITfContext {
        self.context.get()
    }

    pub(crate) fn composition_sink_ptr(&self) -> *mut c_void {
        &self.vtbl_comp_sink as *const _ as *mut c_void
    }

    pub(crate) fn attr_input(&self) -> DWORD {
        self.attr_input.get()
    }

    pub(crate) fn attr_target(&self) -> DWORD {
        self.attr_target.get()
    }

    pub(crate) fn set_leaving(&self, v: bool) {
        self.leaving.set(v);
    }

    pub(crate) fn set_pinyin_row(&self, v: bool) {
        self.pinyin_row.set(v);
    }

    pub(crate) fn set_list_waiting(&self, v: bool) {
        self.list_waiting.set(v);
    }

    pub(crate) fn caret(&self) -> Rect {
        self.caret.get()
    }

    pub(crate) fn set_caret(&self, r: Rect) {
        self.caret.set(r);
    }

    pub(crate) fn committed_snapshot(&self) -> Vec<u16> {
        self.committed.borrow().clone()
    }

    pub(crate) fn set_committed(&self, w: Vec<u16>) {
        *self.committed.borrow_mut() = w;
    }

    pub(crate) unsafe fn window_ref(&self) -> Option<&CandidateWindow> {
        let p = self.window.get();
        if p.is_null() {
            None
        } else {
            Some(&*p)
        }
    }

    unsafe fn update_button(&self) {
        let btn = self.button.get();
        if !btn.is_null() {
            (*btn).update();
        }
    }

    pub fn cancel_pending_shift(&self) {
        self.shift_interrupted.set(true);
    }

    // --- Shift WH_MOUSE hook ---

    unsafe fn arm_shift_hook(&self) {
        let self_ptr = self as *const Self;
        if SHIFT_MOUSE_OWNER.with(|o| o.get()) == self_ptr
            && !SHIFT_MOUSE_HOOK.with(|h| h.get()).is_null()
        {
            return;
        }
        let existing = SHIFT_MOUSE_HOOK.with(|h| h.replace(ptr::null_mut()));
        if !existing.is_null() {
            UnhookWindowsHookEx(existing);
            SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
        }
        SHIFT_MOUSE_OWNER.with(|o| o.set(self_ptr));
        let hook = SetWindowsHookExW(WH_MOUSE, shift_mouse_proc, ptr::null_mut(), GetCurrentThreadId());
        SHIFT_MOUSE_HOOK.with(|h| h.set(hook));
        if hook.is_null() {
            SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
        }
    }

    unsafe fn disarm_shift_hook(&self) {
        let self_ptr = self as *const Self;
        if SHIFT_MOUSE_OWNER.with(|o| o.get()) != self_ptr {
            return;
        }
        let hook = SHIFT_MOUSE_HOOK.with(|h| h.replace(ptr::null_mut()));
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
        SHIFT_MOUSE_OWNER.with(|o| o.set(ptr::null()));
    }

    // --- Activation & Deactivation ---

    unsafe fn activate_ex(&self, thread_mgr: *mut ITfThreadMgr, client_id: DWORD) -> HRESULT {
        if thread_mgr.is_null() {
            return E_INVALIDARG;
        }
        if !self.thread_mgr.get().is_null() {
            self.deactivate();
        }
        self.thread_mgr.set(thread_mgr);
        IUnknown::add_ref(thread_mgr as *mut c_void);
        ACTIVE_SERVICES.fetch_add(1, Ordering::SeqCst);
        self.client_id.set(client_id);
        self.leaving.set(false);
        self.foreground.set(true);
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(false);

        let mut src_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_SOURCE,
            &mut src_raw,
        )) && !src_raw.is_null()
        {
            let src = src_raw as *mut ITfSource;
            let mut tm_cookie = TF_INVALID_COOKIE;
            let mut act_cookie = TF_INVALID_COOKIE;
            ITfSource::advise_sink(
                src,
                &IID_ITF_THREAD_MGR_EVENT_SINK,
                &self.vtbl_thread_mgr_sink as *const _ as *mut c_void,
                &mut tm_cookie,
            );
            ITfSource::advise_sink(
                src,
                &IID_ITF_INPUT_PROCESSOR_PROFILE_ACTIVATION_SINK,
                &self.vtbl_profile_sink as *const _ as *mut c_void,
                &mut act_cookie,
            );
            self.thread_mgr_cookie.set(tm_cookie);
            self.activation_cookie.set(act_cookie);
            com_release(src);
        }

        let mut keys_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_KEYSTROKE_MGR,
            &mut keys_raw,
        )) && !keys_raw.is_null()
        {
            let keys = keys_raw as *mut ITfKeystrokeMgr;
            ITfKeystrokeMgr::advise_key_event_sink(
                keys,
                client_id,
                &self.vtbl_key_sink as *const _ as *mut c_void,
                1,
            );
            com_release(keys);
        }

        let mut cat_raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_CATEGORY_MGR,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_CATEGORY_MGR,
            &mut cat_raw,
        )) && !cat_raw.is_null()
        {
            let cats = cat_raw as *mut ITfCategoryMgr;
            let mut a_in = TF_INVALID_GUIDATOM;
            let mut a_tgt = TF_INVALID_GUIDATOM;
            ITfCategoryMgr::register_guid(cats, &K_ATTR_INPUT, &mut a_in);
            ITfCategoryMgr::register_guid(cats, &K_ATTR_TARGET, &mut a_tgt);
            self.attr_input.set(a_in);
            self.attr_target.set(a_tgt);
            com_release(cats);
        }

        let win = Box::into_raw(CandidateWindow::new(self as *const Self));
        let old_win = self.window.replace(win);
        if !old_win.is_null() {
            drop(Box::from_raw(old_win));
        }

        let btn = LangBarButton::new_com(self as *const Self);
        self.button.set(btn);
        let mut items_raw: *mut c_void = ptr::null_mut();
        if succeeded(IUnknown::query_interface(
            thread_mgr as *mut c_void,
            &IID_ITF_LANG_BAR_ITEM_MGR,
            &mut items_raw,
        )) && !items_raw.is_null()
        {
            let items = items_raw as *mut ITfLangBarItemMgr;
            ITfLangBarItemMgr::add_item(items, btn as *mut c_void);
            com_release(items);
        }

        self.set_open();
        let open = get_compartment(
            thread_mgr as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
        );
        if !open.is_null() {
            let mut open_src_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                open as *mut c_void,
                &IID_ITF_SOURCE,
                &mut open_src_raw,
            )) && !open_src_raw.is_null()
            {
                let open_src = open_src_raw as *mut ITfSource;
                let mut open_cookie = TF_INVALID_COOKIE;
                ITfSource::advise_sink(
                    open_src,
                    &IID_ITF_COMPARTMENT_EVENT_SINK,
                    &self.vtbl_compart_sink as *const _ as *mut c_void,
                    &mut open_cookie,
                );
                self.open_cookie.set(open_cookie);
                com_release(open_src);
            }
            com_release(open);
        }

        // Determine active profile: 中文 or 日本語.
        let mut initialized = false;
        let mut prof_raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut prof_raw,
        )) && !prof_raw.is_null()
        {
            let profiles = prof_raw as *mut ITfInputProcessorProfileMgr;
            let mut p = TfInputProcessorProfile::default();
            if succeeded(ITfInputProcessorProfileMgr::get_active_profile(
                profiles,
                &GUID_TFCAT_TIP_KEYBOARD,
                &mut p,
            )) && p.clsid == K_CLSID
            {
                self.set_language(&p.guid_profile);
                initialized = true;
            }
            com_release(profiles);
        }
        if !initialized {
            let layout_lang = primary_lang_id((GetKeyboardLayout(0) as usize & 0xffff) as u16);
            self.set_language(if layout_lang == LANG_JAPANESE {
                &K_PROFILE_JA
            } else {
                &K_PROFILE_ZH
            });
        }

        let mut focused: *mut ITfDocumentMgr = ptr::null_mut();
        if succeeded(ITfThreadMgr::get_focus(thread_mgr, &mut focused)) && !focused.is_null() {
            self.focus(focused);
            com_release(focused);
        }
        S_OK
    }

    unsafe fn deactivate(&self) -> HRESULT {
        self.leaving.set(true);
        self.foreground.set(true);
        self.disarm_shift_hook();
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(false);
        self.forget_held();

        let ctx = self.context.get();
        if !self.composition.get().is_null() && !ctx.is_null() {
            edit_session_sync(ctx, self.client_id.get(), TF_ES_READWRITE, |ec| {
                self.end_composition(ec, ctx)
            });
        }
        let ctx = self.context.replace(ptr::null_mut());
        if !ctx.is_null() {
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            if self.send(&q) {
                self.reply.borrow_mut().commit.clear();
            }
            com_release(ctx);
        }

        self.stop_watching();
        self.stop_refreshing();
        let win = self.window.replace(ptr::null_mut());
        if !win.is_null() {
            drop(Box::from_raw(win));
        }
        self.end_replay();
        self.held.borrow_mut().clear();
        self.settling.set(false);
        self.rejected.set(false);
        let rw = self.replay_window.replace(ptr::null_mut());
        if !rw.is_null() {
            SetWindowLongPtrW(rw, GWLP_USERDATA, 0);
            DestroyWindow(rw);
        }

        let tm = self.thread_mgr.get();
        let was_active = !tm.is_null();
        let btn = self.button.replace(ptr::null_mut());
        if !btn.is_null() {
            if !tm.is_null() {
                let mut items_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    tm as *mut c_void,
                    &IID_ITF_LANG_BAR_ITEM_MGR,
                    &mut items_raw,
                )) && !items_raw.is_null()
                {
                    let items = items_raw as *mut ITfLangBarItemMgr;
                    ITfLangBarItemMgr::remove_item(items, btn as *mut c_void);
                    com_release(items);
                }
            }
            (*btn).detach();
            (*btn).release();
        }

        if !tm.is_null() {
            let mut keys_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                tm as *mut c_void,
                &IID_ITF_KEYSTROKE_MGR,
                &mut keys_raw,
            )) && !keys_raw.is_null()
            {
                let keys = keys_raw as *mut ITfKeystrokeMgr;
                ITfKeystrokeMgr::unadvise_key_event_sink(keys, self.client_id.get());
                com_release(keys);
            }

            let open = get_compartment(tm as *mut c_void, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
            if !open.is_null() {
                let mut open_src_raw: *mut c_void = ptr::null_mut();
                if succeeded(IUnknown::query_interface(
                    open as *mut c_void,
                    &IID_ITF_SOURCE,
                    &mut open_src_raw,
                )) && !open_src_raw.is_null()
                {
                    let open_src = open_src_raw as *mut ITfSource;
                    ITfSource::unadvise_sink(open_src, self.open_cookie.get());
                    com_release(open_src);
                }
                com_release(open);
            }
            self.open_cookie.set(TF_INVALID_COOKIE);

            let mut src_raw: *mut c_void = ptr::null_mut();
            if succeeded(IUnknown::query_interface(
                tm as *mut c_void,
                &IID_ITF_SOURCE,
                &mut src_raw,
            )) && !src_raw.is_null()
            {
                let src = src_raw as *mut ITfSource;
                ITfSource::unadvise_sink(src, self.thread_mgr_cookie.get());
                ITfSource::unadvise_sink(src, self.activation_cookie.get());
                com_release(src);
            }
            self.thread_mgr_cookie.set(TF_INVALID_COOKIE);
            self.activation_cookie.set(TF_INVALID_COOKIE);
            self.thread_mgr.set(ptr::null_mut());
            com_release(tm);
        }
        self.client_id.set(TF_CLIENTID_NULL);
        if was_active && ACTIVE_SERVICES.fetch_sub(1, Ordering::SeqCst) == 1 {
            close_idle_server_pipes();
        }
        S_OK
    }

    unsafe fn set_open(&self) {
        let tm = self.thread_mgr.get();
        let open = get_compartment(tm as *mut c_void, &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE);
        if !open.is_null() {
            let v = Variant::i4(1);
            ITfCompartment::set_value(open, self.client_id.get(), &v);
            com_release(open);
        }
    }

    unsafe fn bypassed(&self, context: *mut ITfContext) -> bool {
        compartment_value(
            self.thread_mgr.get() as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            1,
        ) == 0
            || (!context.is_null()
                && compartment_value(
                    context as *mut c_void,
                    &GUID_COMPARTMENT_KEYBOARD_DISABLED,
                    0,
                ) != 0)
    }

    unsafe fn drop_composition(&self) {
        self.forget_held();
        self.rejected.set(false);
        if self.settling.replace(false) {
            self.replay();
        }
        if !self.composition.get().is_null() && !self.context.get().is_null() {
            self.type_in(Vec::new());
        }
        if self.reply_is_composing() {
            self.drop_undo();
        }
        if let Some(win) = self.window_ref() {
            win.hide();
        }
    }

    unsafe fn set_language(&self, profile: &Guid) {
        let lang = if *profile == K_PROFILE_JA {
            Lang::Japanese
        } else {
            Lang::Chinese
        };
        let switched = lang != self.lang.get();
        if switched {
            self.warned.set(false);
            self.forget_held();
            self.rejected.set(false);
            if self.settling.replace(false) {
                self.replay();
            }
        }
        self.lang.set(lang);
        let mut q = Request::new(Op::Language);
        q.lang = lang;
        q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            modifier::LOCK
        } else {
            0
        };
        let unsent = self.take_reply_commit();
        if !self.send(&q) {
            let mut r = Reply::default();
            r.lang = lang;
            r.icon = not_ready_icon(lang, Readiness::Unavailable);
            *self.reply.borrow_mut() = r;
        }
        if !unsent.is_empty() {
            self.reply.borrow_mut().commit.insert_str(0, &unsent);
        }
        if switched && !self.context.get().is_null() {
            let commit = self.take_reply_commit();
            self.type_in(to_wide_units(&commit));
        }
        if let Some(win) = self.window_ref() {
            win.hide();
        }
        self.update_button();
        self.watch_readiness();
    }

    unsafe fn active(&self) -> bool {
        let mut ours = true;
        let mut raw: *mut c_void = ptr::null_mut();
        if succeeded(CoCreateInstance(
            &CLSID_TF_INPUT_PROCESSOR_PROFILES,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITF_INPUT_PROCESSOR_PROFILE_MGR,
            &mut raw,
        )) && !raw.is_null()
        {
            let profiles = raw as *mut ITfInputProcessorProfileMgr;
            let mut p = TfInputProcessorProfile::default();
            if succeeded(ITfInputProcessorProfileMgr::get_active_profile(
                profiles,
                &GUID_TFCAT_TIP_KEYBOARD,
                &mut p,
            )) {
                ours = p.clsid == K_CLSID;
            }
            com_release(profiles);
        }
        ours
    }

    unsafe fn follow_layout(&self) {
        let lang = primary_lang_id((GetKeyboardLayout(0) as usize & 0xffff) as u16);
        if lang == LANG_JAPANESE && self.lang.get() != Lang::Japanese {
            self.set_language(&K_PROFILE_JA);
        }
        if lang == LANG_CHINESE && self.lang.get() != Lang::Chinese {
            self.set_language(&K_PROFILE_ZH);
        }
    }

    // --- Focus & Input Scope ---

    unsafe fn on_key_set_focus(&self, foreground: BOOL) -> HRESULT {
        if foreground != 0 {
            let returning = !self.foreground.replace(true);
            let ctx = self.context.get();
            if returning
                && !ctx.is_null()
                && self.composition.get().is_null()
                && self.reply.borrow().commit.is_empty()
            {
                let mut q = Request::new(Op::FocusIn);
                q.lang = self.lang.get();
                let mut before = String::new();
                let mut has_before = false;
                let f = self.query_field(ctx, Some((&mut before, &mut has_before)));
                q.before = before;
                q.has_before = has_before;
                q.learning = f == InputField::Text;
                q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
                    modifier::LOCK
                } else {
                    0
                };
                self.send(&q);
                self.update_button();
            }
            self.watch_readiness();
        } else {
            self.foreground.set(false);
            self.disarm_shift_hook();
            self.shift_focus.set(ptr::null_mut());
            self.shift_interrupted.set(true);
            self.stop_watching();
            self.stop_refreshing();
            self.drop_held();
        }
        S_OK
    }

    unsafe fn focus(&self, focused: *mut ITfDocumentMgr) {
        self.disarm_shift_hook();
        self.shift_focus.set(ptr::null_mut());
        self.shift_interrupted.set(true);
        self.forget_held();
        let prev_ctx = self.context.get();
        if !prev_ctx.is_null() {
            let unsent = self.take_reply_commit();
            let shown = self.reply_preedit_clone();
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            let answered = self.send(&q);
            let mut typed_str = left_in_field(answered, &self.reply.borrow(), &unsent, &shown);
            self.reply.borrow_mut().commit.clear();
            if self.leaving.get() {
                typed_str.clear();
            }
            self.type_in(to_wide_units(&typed_str));
            self.context.set(ptr::null_mut());
            com_release(prev_ctx);
        }
        if let Some(win) = self.window_ref() {
            win.hide();
        }
        self.field.set(InputField::Unknown);
        self.held.borrow_mut().clear();
        self.replayed.borrow_mut().clear();
        self.settling.set(false);
        self.rejected.set(false);
        self.list_waiting.set(false);
        self.stop_watching();
        self.stop_refreshing();
        if !focused.is_null() {
            let mut top: *mut ITfContext = ptr::null_mut();
            if succeeded(ITfDocumentMgr::get_top(focused, &mut top)) && !top.is_null() {
                self.context.set(top);
                self.foreground.set(true);
                let mut q = Request::new(Op::FocusIn);
                q.lang = self.lang.get();
                let mut before = String::new();
                let mut has_before = false;
                let f = self.query_field(top, Some((&mut before, &mut has_before)));
                q.before = before;
                q.has_before = has_before;
                q.learning = f == InputField::Text;
                q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
                    modifier::LOCK
                } else {
                    0
                };
                self.send(&q);
                self.watch_readiness();
            }
        }
        self.update_button();
    }

    unsafe fn query_field(
        &self,
        context: *mut ITfContext,
        mut before_out: Option<(&mut String, &mut bool)>,
    ) -> InputField {
        if let Some((b, has)) = before_out.as_mut() {
            b.clear();
            **has = false;
        }
        let cached = self.field.get();
        if cached != InputField::Unknown {
            if cached != InputField::Password {
                if let Some((b, has)) = before_out {
                    if let Some(s) = self.text_before(context, K_MAX_SURROUNDING_UNITS, false) {
                        *b = s;
                        *has = true;
                    }
                }
            }
            return cached;
        }

        let mut found = InputField::Text;
        let mut prop: *mut ITfReadOnlyProperty = ptr::null_mut();
        let has_prop =
            succeeded(ITfContext::get_app_property(context, &GUID_PROP_INPUTSCOPE, &mut prop))
                && !prop.is_null();
        if !has_prop && before_out.is_none() {
            self.field.set(found);
            return found;
        }

        let mut before_w: Option<Vec<u16>> = None;
        let want_before = before_out.is_some();
        let read_hr = edit_session_sync(context, self.client_id.get(), TF_ES_READ, |ec| {
            let mut sel = TfSelection::default();
            let mut n: ULONG = 0;
            if failed(ITfContext::get_selection(
                context,
                ec,
                TF_DEFAULT_SELECTION,
                1,
                &mut sel,
                &mut n,
            )) || n == 0
                || sel.range.is_null()
            {
                return S_OK;
            }
            if !prop.is_null() {
                let mut v = Variant::default();
                VariantInit(&mut v);
                if succeeded(ITfReadOnlyProperty::get_value(prop, ec, sel.range, &mut v))
                    && v.vt == VT_UNKNOWN
                    && !v.data.punk_val.is_null()
                {
                    let mut scope_raw: *mut c_void = ptr::null_mut();
                    if succeeded(IUnknown::query_interface(
                        v.data.punk_val,
                        &IID_ITF_INPUT_SCOPE,
                        &mut scope_raw,
                    )) && !scope_raw.is_null()
                    {
                        let scope = scope_raw as *mut ITfInputScope;
                        let mut scopes: *mut i32 = ptr::null_mut();
                        let mut count: UINT = 0;
                        if succeeded(ITfInputScope::get_input_scopes(
                            scope,
                            &mut scopes,
                            &mut count,
                        )) {
                            if !scopes.is_null() {
                                for i in 0..count as usize {
                                    let sc = *scopes.add(i);
                                    if sc == IS_PASSWORD {
                                        found = InputField::Password;
                                    } else if sc == IS_PRIVATE && found == InputField::Text {
                                        found = InputField::Private;
                                    }
                                }
                                CoTaskMemFree(scopes as *mut c_void);
                            }
                        }
                        com_release(scope);
                    }
                }
                VariantClear(&mut v);
            }
            if found != InputField::Password && want_before {
                before_w = Self::read_surrounding_before(ec, sel.range, K_MAX_SURROUNDING_UNITS);
            }
            com_release(sel.range);
            S_OK
        });
        com_release(prop);
        if succeeded(read_hr) || !has_prop {
            self.field.set(found);
        }
        if succeeded(read_hr) && found != InputField::Password {
            if let (Some(w), Some((b, has))) = (before_w, before_out) {
                *b = String::from_utf16_lossy(&w);
                *has = true;
            }
        }
        found
    }

    // --- Key Translation ---

    unsafe fn translate_key(&self, w_param: WPARAM, l_param: LPARAM, release: bool) -> Option<Key> {
        let vk = w_param as u32;
        let scan = ((l_param >> 16) & 0xff) as u32;
        let extended = ((l_param >> 24) & 1) != 0;
        let repeat = !release && ((l_param >> 30) & 1) != 0;
        if vk == VK_PROCESSKEY || vk == VK_PACKET {
            return None;
        }
        if repeat && matches!(vk, VK_CAPITAL | VK_SHIFT | VK_LSHIFT | VK_RSHIFT) {
            return None;
        }
        let mut state = [0u8; 256];
        if GetKeyboardState(state.as_mut_ptr()) == 0 {
            return None;
        }
        let mut mods = 0u32;
        if (state[VK_SHIFT as usize] & 0x80) != 0 {
            mods |= modifier::SHIFT;
        }
        if (state[VK_CONTROL as usize] & 0x80) != 0 {
            mods |= modifier::CTRL;
        }
        if (state[VK_MENU as usize] & 0x80) != 0 {
            mods |= modifier::ALT;
        }
        if ((state[VK_LWIN as usize] | state[VK_RWIN as usize]) & 0x80) != 0 {
            self.disarm_shift_hook();
            self.shift_interrupted.set(true);
            return None;
        }
        if (state[VK_CAPITAL as usize] & 1) != 0 {
            mods |= modifier::LOCK;
        }
        if vk == VK_CAPITAL && !release && (mods & (modifier::CTRL | modifier::ALT)) == 0 {
            mods ^= modifier::LOCK;
        }

        let mut sym = special_vk(vk, extended, scan);
        if sym == 0
            && (mods & modifier::ALT) != 0
            && matches!(vk, VK_KANJI | 0xf3 | 0xf4)
        {
            sym = b'`' as u32;
        }
        if sym == 0 {
            state[VK_CONTROL as usize] = 0;
            state[VK_LCONTROL as usize] = 0;
            state[VK_RCONTROL as usize] = 0;
            state[VK_MENU as usize] = 0;
            state[VK_LMENU as usize] = 0;
            state[VK_RMENU as usize] = 0;
            let mut ch = [0u16; 4];
            if ToUnicodeEx(
                vk,
                scan,
                state.as_ptr(),
                ch.as_mut_ptr(),
                4,
                0x4,
                GetKeyboardLayout(0),
            ) != 1
            {
                if !release {
                    self.disarm_shift_hook();
                    self.shift_interrupted.set(true);
                }
                return None;
            }
            sym = if ch[0] < 0x100 {
                ch[0] as u32
            } else {
                0x0100_0000 | ch[0] as u32
            };
        }
        let own = own_mod(sym);
        if own != 0 {
            mods = if release { mods | own } else { mods & !own };
        }
        if sym == 0xffe1 || sym == 0xffe2 {
            if !release {
                self.shift_interrupted.set(false);
                self.shift_focus.set(GetFocus());
                if any_mouse_or_win_held(&state)
                    || (mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0
                {
                    self.disarm_shift_hook();
                    mods |= modifier::NO_TAP;
                } else {
                    self.arm_shift_hook();
                }
            } else {
                self.disarm_shift_hook();
                let sf = self.shift_focus.get();
                let disqualified = any_mouse_or_win_held(&state)
                    || self.shift_interrupted.get()
                    || (!sf.is_null() && GetFocus() != sf);
                self.shift_interrupted.set(false);
                self.shift_focus.set(ptr::null_mut());
                if disqualified {
                    mods |= modifier::NO_TAP;
                }
            }
        } else if !release {
            self.disarm_shift_hook();
        }
        Some(Key::new(sym, mods, release))
    }

    unsafe fn typed_char(w_param: WPARAM, l_param: LPARAM) -> Option<u16> {
        let mut state = [0u8; 256];
        let mut ch = [0u16; 4];
        if GetKeyboardState(state.as_mut_ptr()) == 0 {
            return None;
        }
        let n = ToUnicodeEx(
            w_param as u32,
            ((l_param >> 16) & 0xff) as u32,
            state.as_ptr(),
            ch.as_mut_ptr(),
            4,
            0x4,
            GetKeyboardLayout(0),
        );
        if n == 1 && ch[0] >= 0x20 && ch[0] != 0x7f {
            Some(ch[0])
        } else {
            None
        }
    }

    // --- Server IPC & Recovery ---

    pub(crate) fn drop_undo(&self) {
        {
            let mut r = self.reply.borrow_mut();
            r.preedit = Preedit::default();
            r.page = Default::default();
            r.aux.clear();
        }
        let _ = server().call(Request::new(Op::Reset));
    }

    fn send(&self, request: &Request) -> bool {
        match self.send_into(request) {
            Some(r) => {
                *self.reply.borrow_mut() = r;
                true
            }
            None => false,
        }
    }

    fn send_into(&self, request: &Request) -> Option<Reply> {
        let error = match server().call(request.clone()) {
            Ok(reply) => {
                self.warned.set(false);
                return Some(reply);
            }
            Err(err) => err,
        };
        if error == ERROR_TIMEOUT {
            return None;
        }
        // UAC-elevated apps never start the server (it would run elevated and unreachable by normal apps).
        static ELEVATED: OnceLock<bool> = OnceLock::new();
        let elevated = *ELEVATED.get_or_init(|| unsafe {
            let mut token: HANDLE = ptr::null_mut();
            let mut elev_type: u32 = TOKEN_ELEVATION_TYPE_DEFAULT;
            let mut n: DWORD = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0 {
                GetTokenInformation(
                    token,
                    TOKEN_ELEVATION_TYPE,
                    &mut elev_type as *mut u32 as *mut c_void,
                    std::mem::size_of::<u32>() as DWORD,
                    &mut n,
                );
                CloseHandle(token);
            }
            elev_type == TOKEN_ELEVATION_TYPE_FULL
        });
        if elevated {
            return None;
        }
        let now = unsafe { GetTickCount64() };
        let started = self.server_started.get();
        if started != 0 && now.saturating_sub(started) < 10_000 {
            return None;
        }
        let srv_path = server_path();
        if let Some(dir) = srv_path.parent() {
            let mark = to_wide_str(&dir.join("uninstalling").to_string_lossy());
            if unsafe { GetFileAttributesW(mark.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
                return None;
            }
        }
        self.server_started.set(now);

        let si = StartupInfoW {
            cb: std::mem::size_of::<StartupInfoW>() as DWORD,
            ..StartupInfoW::default()
        };
        let mut pi = ProcessInformation::default();
        let mut cmd = to_wide_str(&format!(
            "\"{}\" /error:{}",
            srv_path.to_string_lossy(),
            error
        ));
        let launched = unsafe {
            CreateProcessW(
                ptr::null(),
                cmd.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_NO_WINDOW | DETACHED_PROCESS,
                ptr::null(),
                ptr::null(),
                &si,
                &mut pi,
            ) != 0
        };
        if !launched {
            return None;
        }
        unsafe { CloseHandle(pi.h_thread) };
        let mut out = None;
        for _ in 0..60 {
            let ended = unsafe { WaitForSingleObject(pi.h_process, 50) == WAIT_OBJECT_0 };
            match server().call(request.clone()) {
                Ok(r) => {
                    out = Some(r);
                    break;
                }
                Err(err) => {
                    if ended || err == ERROR_TIMEOUT {
                        break;
                    }
                }
            }
        }
        unsafe { CloseHandle(pi.h_process) };
        if out.is_some() {
            self.warned.set(false);
        }
        out
    }

    unsafe fn unavailable(
        &self,
        context: *mut ITfContext,
        k: &Key,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> bool {
        let ch = if k.release || (k.mods & (modifier::CTRL | modifier::ALT)) != 0 {
            None
        } else {
            Self::typed_char(w_param, l_param)
        };
        let typed = ch.is_some()
            || (!k.release && k.sym < 0xff00 && (k.mods & (modifier::CTRL | modifier::ALT)) == 0);
        let icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
        let settling = !self.composition.get().is_null() || self.reply_is_composing();
        if settling {
            self.settling.set(true);
            let mut r = self.reply.borrow_mut();
            let mut extra = String::new();
            for seg in &r.preedit.segments {
                extra.push_str(&seg.text);
            }
            if let Some(c) = ch {
                extra.push_str(&String::from_utf16_lossy(&[c]));
            }
            r.commit.push_str(&extra);
            r.preedit = Preedit::default();
            r.page = Default::default();
            r.aux.clear();
        }
        if !settling && self.reply.borrow().icon == icon && (!typed || self.warned.get()) {
            return false;
        }
        {
            let mut r = self.reply.borrow_mut();
            r.lang = self.lang.get();
            r.icon = icon;
            if typed && !self.warned.replace(true) {
                let ui = primary_lang_id(GetUserDefaultUILanguage());
                let ui_lang = if ui == LANG_CHINESE {
                    Lang::Chinese
                } else if ui == LANG_JAPANESE {
                    Lang::Japanese
                } else {
                    Lang::English
                };
                r.notice = not_ready_notice(self.lang.get(), Readiness::Unavailable, ui_lang);
            }
        }
        let held = settling && !k.release && ch.is_none() && !(0xffe1..=0xffee).contains(&k.sym);
        if held {
            self.hold(w_param, l_param, false);
        }
        if settling {
            self.settle_own.set(false);
        }
        self.apply(context);
        settling && !k.release && (ch.is_some() || held)
    }

    // --- Timers: Readiness & Async Candidate Refresh ---

    unsafe fn watch_readiness(&self) {
        if self.poll.get() != 0 || !not_ready(&self.reply.borrow().icon) {
            return;
        }
        let self_ptr = self as *const Self;
        let prev = WATCHING.with(|w| w.get());
        if !prev.is_null() && prev != self_ptr {
            (*prev).stop_watching();
        }
        WATCHING.with(|w| w.set(self_ptr));
        let id = SetTimer(ptr::null_mut(), 0, 1000, Some(readiness_timer_proc));
        self.poll.set(id);
    }

    unsafe fn poll_readiness(&self) {
        let mut q = Request::new(Op::Ready);
        q.lang = self.lang.get();
        let Ok(r) = server().call(q) else {
            return;
        };
        self.warned.set(false);
        let ready_now = !not_ready(&r.icon);
        self.reply.borrow_mut().icon = r.icon;
        self.update_button();
        if ready_now {
            self.stop_watching();
        }
    }

    unsafe fn stop_watching(&self) {
        let id = self.poll.replace(0);
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        let self_ptr = self as *const Self;
        WATCHING.with(|w| {
            if w.get() == self_ptr {
                w.set(ptr::null());
            }
        });
    }

    unsafe fn watch_updates(&self) {
        if !self.reply.borrow().updating {
            self.stop_refreshing();
            return;
        }
        self.refresh_until.set(GetTickCount64() + 2000);
        if self.refresh_timer.get() != 0 {
            return;
        }
        let self_ptr = self as *const Self;
        let prev = REFRESHING.with(|r| r.get());
        if !prev.is_null() && prev != self_ptr {
            (*prev).stop_refreshing();
        }
        REFRESHING.with(|r| r.set(self_ptr));
        let id = SetTimer(ptr::null_mut(), 0, 16, Some(refresh_timer_proc));
        self.refresh_timer.set(id);
    }

    unsafe fn refresh(&self) {
        let until = self.refresh_until.get();
        let ctx = self.context.get();
        if self.settling.get() || ctx.is_null() {
            self.stop_refreshing();
            return;
        }
        if GetTickCount64() >= until {
            self.show_waited();
            self.stop_refreshing();
            return;
        }
        if !self.reply.borrow().commit.is_empty() {
            return;
        }
        let mut q = Request::new(Op::Refresh);
        q.lang = self.lang.get();
        let Ok(r) = server().call(q) else {
            self.show_waited();
            self.stop_refreshing();
            return;
        };
        if r.pending {
            if self.list_waiting.get()
                && GetTickCount64().saturating_sub(self.list_wait_since.get())
                    >= LIST_WAIT.as_millis() as u64
            {
                self.show_waited();
            }
            return;
        }
        if !r.refreshed {
            self.stop_refreshing();
            return;
        }
        let list_only = !self.composition.get().is_null()
            && !self.window.get().is_null()
            && r.commit.is_empty()
            && r.delete_before == 0
            && r.notice.is_empty()
            && same_preedit(&r.preedit, &self.reply.borrow().preedit);
        *self.reply.borrow_mut() = r;
        if list_only {
            if !self.window_waits(false) {
                if let Some(win) = self.window_ref() {
                    let rep = self.reply_clone();
                    let caret = self.caret.get();
                    win.show(&rep, !self.inline_preedit(), &caret);
                }
            }
            self.update_button();
            self.watch_readiness();
            self.watch_updates();
        } else {
            self.apply(ctx);
        }
        self.refresh_until.set(until);
    }

    pub(crate) fn window_waits(&self, commits: bool) -> bool {
        let now = unsafe { GetTickCount64() };
        let wait_eligible = {
            let r = self.reply.borrow();
            r.list_coming && !commits && r.notice.is_empty()
        };
        if wait_eligible {
            if !self.list_waiting.get() {
                self.list_waiting.set(true);
                self.list_wait_since.set(now);
            }
            if now.saturating_sub(self.list_wait_since.get()) < LIST_WAIT.as_millis() as u64 {
                return true;
            }
        }
        self.list_waiting.set(false);
        false
    }

    unsafe fn show_waited(&self) {
        if !self.list_waiting.replace(false) {
            return;
        }
        if let Some(win) = self.window_ref() {
            let rep = self.reply_clone();
            let caret = self.caret.get();
            win.show(&rep, !self.inline_preedit(), &caret);
        }
    }

    unsafe fn stop_refreshing(&self) {
        let id = self.refresh_timer.replace(0);
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        let self_ptr = self as *const Self;
        REFRESHING.with(|r| {
            if r.get() == self_ptr {
                r.set(ptr::null());
            }
        });
    }

    // --- Apply, DrawQueue, and Key Replay ---

    unsafe fn apply(&self, context: *mut ITfContext) {
        let deleting = std::mem::replace(&mut self.reply.borrow_mut().delete_before, 0);
        let commit = if deleting > 0 {
            self.undone(deleting)
        } else {
            Vec::new()
        };
        if deleting > 0 && commit.is_empty() {
            self.drop_undo();
        }
        if !context.is_null()
            && (!self.composition.get().is_null() || !self.reply.borrow().page.is_empty())
        {
            self.draw_queue
                .borrow_mut()
                .ask(GetTickCount64() as u32);
        }
        let generation = self.draw_gen.get();
        if !context.is_null() {
            // Keep both TextService and ITfContext alive if the edit session runs asynchronously.
            self.add_ref();
            IUnknown::add_ref(context as *mut c_void);
            struct SessionGuard {
                svc: *const TextService,
                ctx: *mut ITfContext,
            }
            impl SessionGuard {
                fn svc(&self) -> *const TextService {
                    self.svc
                }
                fn ctx(&self) -> *mut ITfContext {
                    self.ctx
                }
            }
            impl Drop for SessionGuard {
                fn drop(&mut self) {
                    unsafe {
                        com_release(self.ctx);
                        (*self.svc).release();
                    }
                }
            }
            let guard = SessionGuard {
                svc: self as *const Self,
                ctx: context,
            };
            let sync = !commit.is_empty();
            let commit_for_session = commit.clone();
            let hr = edit_session(
                context,
                self.client_id.get(),
                sync,
                TF_ES_READWRITE,
                move |ec| {
                    // Move the entire SessionGuard into the closure (avoiding Rust 2021
                    // disjoint field capture) so both COM refs live until the session ends.
                    let guard = guard;
                    let svc = &*guard.svc();
                    let ctx = guard.ctx();
                    if generation != svc.draw_gen.get() {
                        return S_OK;
                    }
                    let mut hr = svc.update(ec, ctx, &commit_for_session);
                    if generation != svc.draw_gen.get() {
                        return hr;
                    }
                    if svc.send_held() {
                        let del =
                            std::mem::replace(&mut svc.reply.borrow_mut().delete_before, 0);
                        let undo = if del > 0 { svc.undone(del) } else { Vec::new() };
                        if del > 0 && undo.is_empty() {
                            svc.drop_undo();
                        }
                        hr = svc.update(ec, ctx, &undo);
                        if generation != svc.draw_gen.get() {
                            return hr;
                        }
                        svc.update_button();
                        svc.watch_readiness();
                        svc.watch_updates();
                    }
                    svc.rejected.set(false);
                    if svc.settling.replace(false) {
                        svc.replay();
                    }
                    hr
                },
            );
            if failed(hr) {
                self.draw_queue.borrow_mut().pending = false;
                self.rejected.set(self.settling.get());
                if !commit.is_empty() {
                    self.drop_undo();
                }
            }
        } else {
            let mut r = self.reply.borrow_mut();
            r.commit.clear();
            r.notice.clear();
        }
        self.update_button();
        self.watch_readiness();
        self.watch_updates();
    }

    unsafe fn send_held(&self) -> bool {
        let keys = self.draw_queue.borrow_mut().drawn();
        self.stop_draw_timer();
        if keys.is_empty() {
            return false;
        }
        let (mut commit, mut deleting) = {
            let mut r = self.reply.borrow_mut();
            (
                std::mem::take(&mut r.commit),
                std::mem::replace(&mut r.delete_before, 0),
            )
        };
        let mut i = 0usize;
        let mut answered = true;
        while i < keys.len() {
            let q = &keys[i].0;
            if DrawQueue::<Held>::acts_on_list(&q.key)
                && self.list_waiting.get()
                && self.box_wait() == 0
            {
                self.show_waited();
            }
            answered = self.send(q);
            if !answered {
                break;
            }
            let taken = {
                let mut r = self.reply.borrow_mut();
                commit.push_str(&std::mem::take(&mut r.commit));
                if r.delete_before != 0 {
                    deleting = std::mem::replace(&mut r.delete_before, 0);
                }
                r.taken
            };
            if !taken && !q.key.release {
                break;
            }
            i += 1;
        }
        if i < keys.len() {
            if !answered {
                let mut r = self.reply.borrow_mut();
                for seg in &r.preedit.segments {
                    commit.push_str(&seg.text);
                }
                r.preedit = Preedit::default();
                r.page = Default::default();
                r.aux.clear();
                r.icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
            }
            for (j, (req, held)) in keys.iter().enumerate().skip(i) {
                if req.key.release {
                    continue;
                }
                let mut h = *held;
                h.own = !answered || j > i;
                let mut held_vec = self.held.borrow_mut();
                if held_vec.is_empty() {
                    self.held_for.set(GetFocus());
                }
                held_vec.push(h);
            }
            self.settling.set(true);
            self.settle_own.set(true);
        }
        {
            let mut r = self.reply.borrow_mut();
            r.commit = commit;
            r.delete_before = deleting;
        }
        true
    }

    unsafe fn release_held(&self) {
        let ctx = self.draw_context.get();
        if ctx.is_null() {
            self.stop_draw_timer();
            return;
        }
        IUnknown::add_ref(ctx as *mut c_void);
        if self.send_held() {
            self.apply(ctx);
        }
        com_release(ctx);
    }

    unsafe fn forget_held(&self) {
        self.draw_gen.set(self.draw_gen.get().wrapping_add(1));
        self.drop_held();
    }

    unsafe fn drop_held(&self) {
        *self.draw_queue.borrow_mut() = DrawQueue::default();
        self.stop_draw_timer();
    }

    unsafe fn stop_draw_timer(&self) {
        let id = self.draw_timer.replace(0);
        if id != 0 {
            KillTimer(ptr::null_mut(), id);
        }
        let self_ptr = self as *const Self;
        DRAW_WAITING.with(|d| {
            if d.get() == self_ptr {
                d.set(ptr::null());
            }
        });
        com_release(self.draw_context.replace(ptr::null_mut()));
    }

    unsafe fn held_key(w_param: WPARAM, l_param: LPARAM) -> Held {
        let mut h = Held {
            w_param,
            l_param,
            state: [0u8; 256],
            own: false,
        };
        GetKeyboardState(h.state.as_mut_ptr());
        h
    }

    fn box_wait(&self) -> u32 {
        let waited = unsafe { GetTickCount64() }.saturating_sub(self.list_wait_since.get());
        let wait = LIST_WAIT.as_millis() as u64;
        if self.list_waiting.get() && waited < wait {
            (wait - waited) as u32
        } else {
            0
        }
    }

    unsafe fn hold(&self, w_param: WPARAM, l_param: LPARAM, own: bool) {
        let mut h = Self::held_key(w_param, l_param);
        h.own = own;
        let mut held_vec = self.held.borrow_mut();
        if held_vec.is_empty() {
            self.held_for.set(GetFocus());
        }
        held_vec.push(h);
    }

    unsafe fn replay(&self) {
        if self.replay_window.get().is_null() {
            let cls_w = to_wide_str("SebType.Replay");
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as UINT,
                lpfn_wnd_proc: Some(Self::replay_proc),
                h_instance: dll_instance(),
                lpsz_class_name: cls_w.as_ptr(),
                ..WndClassExW::default()
            };
            RegisterClassExW(&wc);
            let empty_w = [0u16; 1];
            let rw = CreateWindowExW(
                0,
                cls_w.as_ptr(),
                empty_w.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                dll_instance(),
                ptr::null_mut(),
            );
            if !rw.is_null() {
                SetWindowLongPtrW(rw, GWLP_USERDATA, self as *const Self as isize);
                self.replay_window.set(rw);
            }
        }
        let newly_held = std::mem::take(&mut *self.held.borrow_mut());
        if !newly_held.is_empty() {
            let mut rep = self.replayed.borrow_mut();
            rep.splice(0..0, newly_held);
        }
        let rw = self.replay_window.get();
        let has_replayed = !self.replayed.borrow().is_empty();
        if !rw.is_null() && has_replayed && !self.replaying.replace(true) {
            GetKeyboardState(self.real_state.borrow_mut().as_mut_ptr());
            PostMessageW(rw, K_REPLAY_NEXT, 0, 0);
        }
    }

    unsafe fn end_replay(&self) {
        self.replay_own.set(false);
        if self.replaying.replace(false) {
            let rw = self.replay_window.get();
            if !rw.is_null() {
                KillTimer(rw, 1);
            }
            let mut st = self.real_state.borrow_mut();
            const MOD_VKS: [u32; 11] = [
                VK_SHIFT,
                VK_LSHIFT,
                VK_RSHIFT,
                VK_CONTROL,
                VK_LCONTROL,
                VK_RCONTROL,
                VK_MENU,
                VK_LMENU,
                VK_RMENU,
                VK_LWIN,
                VK_RWIN,
            ];
            for vk in MOD_VKS {
                let idx = vk as usize;
                st[idx] = (st[idx] & 1) | if GetAsyncKeyState(vk as i32) < 0 { 0x80 } else { 0 };
            }
            SetKeyboardState(st.as_ptr());
        }
        self.replayed.borrow_mut().clear();
    }

    unsafe extern "system" fn replay_proc(
        hwnd: HWND,
        msg: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        let self_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TextService;
        if self_ptr.is_null()
            || (msg != K_REPLAY_NEXT && msg != K_REPLAY_AFTER && msg != WM_TIMER)
        {
            return DefWindowProcW(hwnd, msg, w_param, l_param);
        }
        let this = &*self_ptr;
        if msg == WM_TIMER {
            this.end_replay();
        } else if msg == K_REPLAY_AFTER {
            PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
        } else {
            let next_held = {
                let mut rep = this.replayed.borrow_mut();
                if rep.is_empty() || GetFocus() != this.held_for.get() {
                    None
                } else {
                    Some(rep.remove(0))
                }
            };
            let Some(h) = next_held else {
                this.end_replay();
                return 0;
            };
            SetTimer(hwnd, 1, 1000, None);
            SetKeyboardState(h.state.as_ptr());
            if h.own {
                let ctx = this.context.get();
                if ctx.is_null() {
                    PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
                    return 0;
                }
                IUnknown::add_ref(ctx as *mut c_void);
                let generation = this.draw_gen.get();
                let mut eaten: BOOL = 0;
                this.replay_own.set(true);
                let down_lparam = (h.l_param as usize & !0xc000_0000usize) as LPARAM;
                this.key_event(ctx, h.w_param, down_lparam, false, false, &mut eaten);
                this.replay_own.set(false);
                let still = this.draw_gen.get() == generation
                    && this.context.get() == ctx
                    && GetFocus() == this.held_for.get();
                if still && eaten != 0 {
                    let mut up: BOOL = 0;
                    this.replay_own.set(true);
                    let up_lparam = (h.l_param as usize | 0xc000_0000usize) as LPARAM;
                    this.key_event(ctx, h.w_param, up_lparam, true, false, &mut up);
                    this.replay_own.set(false);
                }
                com_release(ctx);
                if !still {
                    this.end_replay();
                    return 0;
                }
                if eaten != 0 {
                    PostMessageW(hwnd, K_REPLAY_NEXT, 0, 0);
                    return 0;
                }
            }
            let sys = (h.state[VK_MENU as usize] & 0x80) != 0
                && (h.state[VK_CONTROL as usize] & 0x80) == 0;
            let down_l = (h.l_param as usize & !0xc000_0000usize) as LPARAM;
            let up_l = (h.l_param as usize | 0xc000_0000usize) as LPARAM;
            PostMessageW(
                this.held_for.get(),
                if sys { WM_SYSKEYDOWN } else { WM_KEYDOWN },
                h.w_param,
                down_l,
            );
            PostMessageW(
                this.held_for.get(),
                if sys { WM_SYSKEYUP } else { WM_KEYUP },
                h.w_param,
                up_l,
            );
            PostMessageW(hwnd, K_REPLAY_AFTER, 0, 0);
        }
        0
    }

    // --- Core Key Handling ---

    unsafe fn key_event(
        &self,
        context: *mut ITfContext,
        w_param: WPARAM,
        l_param: LPARAM,
        release: bool,
        test: bool,
        eaten: *mut BOOL,
    ) {
        *eaten = 0;
        let tested = self.tested.get();
        if !test && tested.pending && tested.w_param == w_param && tested.release == release {
            self.tested.set(Tested::default());
            *eaten = if tested.eaten { 1 } else { 0 };
            return;
        }
        self.tested.set(Tested::default());
        if (self.replaying.get() && !self.replay_own.get()) || context.is_null() {
            return;
        }
        if self.bypassed(context) {
            self.drop_composition();
            return;
        }
        let f = self.query_field(context, None);
        if f == InputField::Password {
            return;
        }
        self.follow_layout();
        let Some(k) = self.translate_key(w_param, l_param, release) else {
            return;
        };
        let mut q = Request::new(Op::Key);
        q.lang = self.lang.get();
        q.learning = f != InputField::Private;
        q.key = k;

        if types_text(&q.key) {
            if let Some(win) = self.window_ref() {
                if win.noticing() {
                    win.hide();
                }
            }
        }
        if let Some(win) = self.window_ref() {
            if win.has_expanded_key() {
                if self.settling.get()
                    || self.list_waiting.get()
                    || !self.draw_queue.borrow().keys.is_empty()
                {
                    if !release && !is_modifier(q.key.sym) {
                        win.collapse(true);
                    }
                } else {
                    let res = win.handle_expanded_key(&q.key);
                    if res.kind != ExpandedKeyKind::PassThrough {
                        match res.kind {
                            ExpandedKeyKind::FetchPage => {
                                self.fetch_expanded(
                                    win.expanded_page_start(),
                                    win.expanded_fetch_count(),
                                );
                            }
                            ExpandedKeyKind::SelectGlobal => {
                                win.collapse(false);
                                self.select_at(res.global_index);
                            }
                            ExpandedKeyKind::Collapse => {
                                win.collapse(false);
                                self.collapse_expanded(res.global_index);
                            }
                            ExpandedKeyKind::Swallow
                            | ExpandedKeyKind::Redraw
                            | ExpandedKeyKind::PassThrough => {}
                        }
                        *eaten = 1;
                        if test {
                            self.tested.set(Tested {
                                w_param,
                                release,
                                eaten: true,
                                pending: true,
                            });
                        }
                        return;
                    }
                }
            }
        }

        if q.key.sym == 0xff08
            && (q.key.mods & modifier::CTRL) != 0
            && !release
            && self.lang.get() == Lang::Japanese
        {
            let comm_len = self.committed.borrow().len();
            if comm_len > 0 {
                let max_u = K_MAX_SURROUNDING_UNITS.max(comm_len as LONG);
                if let Some(before) = self.text_before(context, max_u, true) {
                    q.before = before;
                    q.has_before = true;
                }
            }
        } else if self.composition.get().is_null()
            && !release
            && !is_modifier(q.key.sym)
            && (q.key.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0
            && (self.lang.get() == Lang::Chinese || self.lang.get() == Lang::Japanese)
            && !is_latin_icon(&self.reply.borrow().icon)
            && !(self.lang.get() == Lang::Chinese && (q.key.mods & modifier::LOCK) != 0)
        {
            if let Some(before) = self.text_before(context, K_MAX_SURROUNDING_UNITS, false) {
                q.before = before;
                q.has_before = true;
            }
        }

        if self.settling.get() {
            if release || (0xffe1..=0xffee).contains(&q.key.sym) {
                return;
            }
            self.hold(w_param, l_param, self.settle_own.get());
            if self.rejected.get() {
                self.apply(context);
            }
            *eaten = 1;
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: true,
                    pending: true,
                });
            }
            return;
        }

        let now = GetTickCount64() as u32;
        let held_by_draw = self
            .draw_queue
            .borrow_mut()
            .holds(q.clone(), Self::held_key(w_param, l_param), now);
        if held_by_draw {
            if self.draw_timer.get() == 0 {
                DRAW_WAITING.with(|d| d.set(self as *const Self));
                IUnknown::add_ref(context as *mut c_void);
                com_release(self.draw_context.replace(context));
                let since = self.draw_queue.borrow().since;
                let wait = DrawQueue::<Held>::WAIT_MS
                    .saturating_sub(now.wrapping_sub(since))
                    .max(1);
                let id = SetTimer(ptr::null_mut(), 0, wait, Some(draw_timer_proc));
                self.draw_timer.set(id);
            }
            *eaten = 1;
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: true,
                    pending: true,
                });
            }
            return;
        }
        if !self.draw_queue.borrow().keys.is_empty() && DrawQueue::<Held>::modifier_key(&q.key) {
            return;
        }

        let mut earlier = String::new();
        let mut earlier_delete = 0i32;
        if self.send_held() {
            if self.settling.get() {
                let held = !release && !DrawQueue::<Held>::modifier_key(&q.key);
                if held {
                    self.hold(w_param, l_param, true);
                }
                self.apply(context);
                *eaten = if held { 1 } else { 0 };
                if test {
                    self.tested.set(Tested {
                        w_param,
                        release,
                        eaten: held,
                        pending: true,
                    });
                }
                return;
            }
            let mut r = self.reply.borrow_mut();
            earlier = std::mem::take(&mut r.commit);
            earlier_delete = std::mem::replace(&mut r.delete_before, 0);
        }

        if DrawQueue::<Held>::acts_on_list(&q.key)
            && self.list_waiting.get()
            && self.box_wait() == 0
        {
            self.show_waited();
        }
        let answered = self.send(&q);
        {
            let mut r = self.reply.borrow_mut();
            if !earlier.is_empty() {
                r.commit.insert_str(0, &earlier);
            }
            if r.delete_before == 0 {
                r.delete_before = earlier_delete;
            }
        }
        if !answered {
            let took = self.unavailable(context, &q.key, w_param, l_param);
            *eaten = if took { 1 } else { 0 };
            if test {
                self.tested.set(Tested {
                    w_param,
                    release,
                    eaten: took,
                    pending: true,
                });
            }
            return;
        }
        let taken = self.reply.borrow().taken;
        *eaten = if taken { 1 } else { 0 };
        if test {
            self.tested.set(Tested {
                w_param,
                release,
                eaten: taken,
                pending: true,
            });
        }
        self.apply(context);
    }

    // --- Candidate window clicks/wheel and tray button picks ---

    pub unsafe fn select(&self, index_on_page: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::Select);
        q.index = index_on_page;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn select_at(&self, global_index: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::SelectAt);
        q.index = global_index;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn page(&self, next: bool) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(Op::Page);
        q.next = next;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn fetch_expanded(&self, offset: i32, count: i32) {
        if self.list_waiting.get() {
            return;
        }
        let Some(win) = self.window_ref() else {
            return;
        };
        let mut q = Request::new(Op::Candidates);
        q.lang = self.lang.get();
        q.index = offset;
        q.count = if count > 0 { count } else { EXPANDED_FETCH_COUNT };
        match server().call(q) {
            Ok(r) if r.refreshed => {
                let caret = self.caret.get();
                win.show_expanded(&r, !self.inline_preedit(), &caret);
            }
            _ => {
                win.collapse(false);
            }
        }
    }

    pub unsafe fn collapse_expanded(&self, global_cursor: i32) {
        if self.list_waiting.get() {
            return;
        }
        let mut q = Request::new(if global_cursor >= 0 {
            Op::HighlightAt
        } else {
            Op::State
        });
        q.lang = self.lang.get();
        q.index = global_cursor;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn menu(&self, index: i32) {
        self.follow_layout();
        let mut q = Request::new(Op::Menu);
        q.lang = self.lang.get();
        q.index = index;
        if self.send(&q) {
            self.apply(self.context.get());
        }
    }

    pub unsafe fn refresh_menu(&self) {
        self.follow_layout();
        let mut q = Request::new(Op::State);
        q.lang = self.lang.get();
        // Always receive into a temporary Reply and copy only tray metadata (lang/icon/menu) so an
        // idle menu refresh never inherits another app's preedit, page, or commit (#872).
        if let Some(r) = self.send_into(&q) {
            {
                let mut cur = self.reply.borrow_mut();
                cur.lang = r.lang;
                cur.icon = r.icon;
                cur.menu = r.menu;
            }
            self.update_button();
        }
    }

    pub unsafe fn toggle_latin(&self) {
        self.follow_layout();
        if compartment_value(
            self.thread_mgr.get() as *mut c_void,
            &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            1,
        ) == 0
        {
            self.set_open();
            self.refresh_menu();
            self.update_button();
            return;
        }
        let mut q = Request::new(Op::Latin);
        q.lang = self.lang.get();
        q.key.mods = if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            modifier::LOCK
        } else {
            0
        };
        if self.send(&q) {
            self.apply(self.context.get());
        } else {
            {
                let mut r = self.reply.borrow_mut();
                r.lang = self.lang.get();
                r.icon = not_ready_icon(self.lang.get(), Readiness::Unavailable);
            }
            self.update_button();
            self.watch_readiness();
        }
    }

    unsafe fn on_composition_terminated(
        &self,
        ec: DWORD,
        composition: *mut ITfComposition,
    ) -> HRESULT {
        if composition == self.composition.get() && !composition.is_null() {
            self.drop_held();
            let unsent = self.take_reply_commit();
            let shown = self.reply_preedit_clone();
            let mut q = Request::new(Op::FocusOut);
            q.lang = self.lang.get();
            let answered = self.send(&q);
            let mut typed_str = left_in_field(answered, &self.reply.borrow(), &unsent, &shown);
            self.reply.borrow_mut().commit.clear();
            if !self.leaving.get() && !self.active() {
                self.leaving.set(true);
            }
            if self.leaving.get() {
                typed_str.clear();
            }
            let typed = to_wide_units(&typed_str);
            if self.leaving.get() || !typed.is_empty() {
                let mut range: *mut ITfRange = ptr::null_mut();
                if succeeded(ITfComposition::get_range(composition, &mut range))
                    && !range.is_null()
                {
                    let ptr_text = if typed.is_empty() {
                        [0u16; 1].as_ptr()
                    } else {
                        typed.as_ptr()
                    };
                    ITfRange::set_text(range, ec, 0, ptr_text, typed.len() as LONG);
                    com_release(range);
                }
            }
            com_release(self.composition.replace(ptr::null_mut()));
            if let Some(win) = self.window_ref() {
                win.hide();
            }
        }
        S_OK
    }
}

// --- COM Vtable Thunks for TextService (slots 0..6) ---

macro_rules! iunknown_thunks {
    ($slot:expr, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "system" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            TextService::from_slot(this, $slot).query_interface(riid, out)
        }
        unsafe extern "system" fn $addref(this: *mut c_void) -> ULONG {
            TextService::from_slot(this, $slot).add_ref()
        }
        unsafe extern "system" fn $release(this: *mut c_void) -> ULONG {
            TextService::from_slot(this, $slot).release()
        }
    };
}

iunknown_thunks!(0, ts0_qi, ts0_addref, ts0_release);
iunknown_thunks!(1, ts1_qi, ts1_addref, ts1_release);
iunknown_thunks!(2, ts2_qi, ts2_addref, ts2_release);
iunknown_thunks!(3, ts3_qi, ts3_addref, ts3_release);
iunknown_thunks!(4, ts4_qi, ts4_addref, ts4_release);
iunknown_thunks!(5, ts5_qi, ts5_addref, ts5_release);
iunknown_thunks!(6, ts6_qi, ts6_addref, ts6_release);

// Slot 0: ITfTextInputProcessorEx
unsafe extern "system" fn ts_activate(
    this: *mut c_void,
    tm: *mut ITfThreadMgr,
    tid: DWORD,
) -> HRESULT {
    TextService::from_slot(this, 0).activate_ex(tm, tid)
}
unsafe extern "system" fn ts_deactivate(this: *mut c_void) -> HRESULT {
    TextService::from_slot(this, 0).deactivate()
}
unsafe extern "system" fn ts_activate_ex(
    this: *mut c_void,
    tm: *mut ITfThreadMgr,
    tid: DWORD,
    _flags: DWORD,
) -> HRESULT {
    TextService::from_slot(this, 0).activate_ex(tm, tid)
}

// Slot 1: ITfThreadMgrEventSink
unsafe extern "system" fn ts_noop_doc(_: *mut c_void, _: *mut ITfDocumentMgr) -> HRESULT {
    S_OK
}
unsafe extern "system" fn ts_tm_set_focus(
    this: *mut c_void,
    focused: *mut ITfDocumentMgr,
    _prev: *mut ITfDocumentMgr,
) -> HRESULT {
    TextService::from_slot(this, 1).focus(focused);
    S_OK
}
unsafe extern "system" fn ts_noop_ctx(_: *mut c_void, _: *mut ITfContext) -> HRESULT {
    S_OK
}

// Slot 2: ITfKeyEventSink
unsafe extern "system" fn ts_key_set_focus(this: *mut c_void, foreground: BOOL) -> HRESULT {
    TextService::from_slot(this, 2).on_key_set_focus(foreground)
}
unsafe extern "system" fn ts_test_key_down(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, false, true, eaten);
    S_OK
}
unsafe extern "system" fn ts_test_key_up(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, true, true, eaten);
    S_OK
}
unsafe extern "system" fn ts_key_down(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, false, false, eaten);
    S_OK
}
unsafe extern "system" fn ts_key_up(
    this: *mut c_void,
    ctx: *mut ITfContext,
    w: WPARAM,
    l: LPARAM,
    eaten: *mut BOOL,
) -> HRESULT {
    TextService::from_slot(this, 2).key_event(ctx, w, l, true, false, eaten);
    S_OK
}
unsafe extern "system" fn ts_preserved_key(
    _: *mut c_void,
    _: *mut ITfContext,
    _: *const Guid,
    eaten: *mut BOOL,
) -> HRESULT {
    if !eaten.is_null() {
        *eaten = 0;
    }
    S_OK
}

// Slot 3: ITfCompositionSink
unsafe extern "system" fn ts_comp_terminated(
    this: *mut c_void,
    ec: DWORD,
    comp: *mut ITfComposition,
) -> HRESULT {
    TextService::from_slot(this, 3).on_composition_terminated(ec, comp)
}

// Slot 4: ITfDisplayAttributeProvider
unsafe extern "system" fn ts_enum_attr(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = AttributeEnum::new_com(0);
    S_OK
}
unsafe extern "system" fn ts_get_attr(
    _this: *mut c_void,
    guid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || guid.is_null() {
        return E_INVALIDARG;
    }
    let g = *guid;
    *out = if g == K_ATTR_INPUT {
        attribute_info(0)
    } else if g == K_ATTR_TARGET {
        attribute_info(1)
    } else {
        ptr::null_mut()
    };
    if (*out).is_null() {
        E_INVALIDARG
    } else {
        S_OK
    }
}

// Slot 5: ITfInputProcessorProfileActivationSink
unsafe extern "system" fn ts_on_activated(
    this: *mut c_void,
    profile_type: DWORD,
    _langid: LANGID,
    clsid: *const Guid,
    _catid: *const Guid,
    profile: *const Guid,
    _hkl: HKL,
    flags: DWORD,
) -> HRESULT {
    if profile_type != TF_PROFILETYPE_INPUTPROCESSOR
        || clsid.is_null()
        || *clsid != K_CLSID
        || profile.is_null()
    {
        return S_OK;
    }
    let svc = TextService::from_slot(this, 5);
    let leaving = (flags & TF_IPSINK_FLAG_ACTIVE) == 0;
    svc.leaving.set(leaving);
    if !leaving {
        svc.set_open();
        svc.set_language(&*profile);
    }
    S_OK
}

// Slot 6: ITfCompartmentEventSink
unsafe extern "system" fn ts_on_change(this: *mut c_void, guid: *const Guid) -> HRESULT {
    let svc = TextService::from_slot(this, 6);
    if !svc.leaving.get()
        && !guid.is_null()
        && *guid == GUID_COMPARTMENT_KEYBOARD_OPENCLOSE
        && !svc.thread_mgr.get().is_null()
        && svc.bypassed(ptr::null_mut())
    {
        svc.drop_composition();
    }
    S_OK
}

static TS_TIP_VTBL: ITfTextInputProcessorExVtbl = ITfTextInputProcessorExVtbl {
    base: ITfTextInputProcessorVtbl {
        base: IUnknownVtbl {
            QueryInterface: ts0_qi,
            AddRef: ts0_addref,
            Release: ts0_release,
        },
        Activate: ts_activate,
        Deactivate: ts_deactivate,
    },
    ActivateEx: ts_activate_ex,
};

static TS_TM_SINK_VTBL: ITfThreadMgrEventSinkVtbl = ITfThreadMgrEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts1_qi,
        AddRef: ts1_addref,
        Release: ts1_release,
    },
    OnInitDocumentMgr: ts_noop_doc,
    OnUninitDocumentMgr: ts_noop_doc,
    OnSetFocus: ts_tm_set_focus,
    OnPushContext: ts_noop_ctx,
    OnPopContext: ts_noop_ctx,
};

static TS_KEY_SINK_VTBL: ITfKeyEventSinkVtbl = ITfKeyEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts2_qi,
        AddRef: ts2_addref,
        Release: ts2_release,
    },
    OnSetFocus: ts_key_set_focus,
    OnTestKeyDown: ts_test_key_down,
    OnTestKeyUp: ts_test_key_up,
    OnKeyDown: ts_key_down,
    OnKeyUp: ts_key_up,
    OnPreservedKey: ts_preserved_key,
};

static TS_COMP_SINK_VTBL: ITfCompositionSinkVtbl = ITfCompositionSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts3_qi,
        AddRef: ts3_addref,
        Release: ts3_release,
    },
    OnCompositionTerminated: ts_comp_terminated,
};

static TS_ATTR_PROV_VTBL: ITfDisplayAttributeProviderVtbl = ITfDisplayAttributeProviderVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts4_qi,
        AddRef: ts4_addref,
        Release: ts4_release,
    },
    EnumDisplayAttributeInfo: ts_enum_attr,
    GetDisplayAttributeInfo: ts_get_attr,
};

static TS_PROFILE_SINK_VTBL: ITfInputProcessorProfileActivationSinkVtbl =
    ITfInputProcessorProfileActivationSinkVtbl {
        base: IUnknownVtbl {
            QueryInterface: ts5_qi,
            AddRef: ts5_addref,
            Release: ts5_release,
        },
        OnActivated: ts_on_activated,
    };

static TS_COMPART_SINK_VTBL: ITfCompartmentEventSinkVtbl = ITfCompartmentEventSinkVtbl {
    base: IUnknownVtbl {
        QueryInterface: ts6_qi,
        AddRef: ts6_addref,
        Release: ts6_release,
    },
    OnChange: ts_on_change,
};
