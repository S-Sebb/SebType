// SebType Apache-2.0 popup controller unifying CandidateRenderer, WaylandPopup, X11Popup, and notice timer.
// Written from scratch for SebType. Apache-2.0, SebType.
use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs;
use std::rc::{Rc, Weak};

use sebtype_core::{
    is_modifier, Candidate, ExpandedGridMetrics, ExpandedGridState, ExpandedKeyKind, Key, Lang,
    EXPANDED_ROWS,
};

use crate::app::{EventLoopPtr, PanelUpdate, SebTypeApp};
use crate::ui::candidate_layout::{page_word, CandidateConfig, CandidateLayout};
use crate::ui::candidate_renderer::{CandidateRenderer, PillState, RenderState, RenderedBuffer};
use crate::ui::x11_popup::CaretRect;

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CStr};
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_bus, sd_bus_error, sd_bus_match_signal, sd_bus_message, sd_bus_message_read,
    sd_bus_slot, sd_event_add_time, sd_event_now, sd_event_source, sd_event_source_set_enabled,
    sd_event_source_set_time, SD_EVENT_OFF, SD_EVENT_ONESHOT,
};
#[cfg(has_system_libs)]
use crate::ui::wayland_popup::WaylandPopup;
#[cfg(has_system_libs)]
use crate::ui::x11_popup::X11Popup;

#[cfg(has_system_libs)]
const NOTICE_DURATION_US: u64 = 1_000_000; // 1000 ms auto-hide for language indicator pill

#[cfg(has_system_libs)]
pub type BusPtr = *mut sd_bus;
#[cfg(not(has_system_libs))]
pub type BusPtr = *mut std::ffi::c_void;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PopupBackend {
    Wayland,
    X11,
}

#[allow(dead_code)]
struct PopupControllerState {
    event: EventLoopPtr,
    bus: BusPtr,
    #[cfg(has_system_libs)]
    portal_settings_slot: *mut sd_bus_slot,
    #[cfg(has_system_libs)]
    notice_timer: *mut sd_event_source,

    #[cfg(has_system_libs)]
    wayland_popup: Option<Rc<WaylandPopup>>,
    #[cfg(has_system_libs)]
    x11_popup: Option<Rc<X11Popup>>,

    showing_notice: bool,
    active_backend: PopupBackend,
    page_word: String,
    keep_width: f32,
    expanded: ExpandedGridState,
    expanded_items: Vec<Candidate>,
    expanded_has_more: bool,

    has_last_candidates: bool,
    last_render_state: RenderState,
    last_pill_state: PillState,
    last_caret: CaretRect,
}

pub struct PopupController {
    app: Weak<SebTypeApp>,
    renderer: RefCell<CandidateRenderer>,
    state: RefCell<PopupControllerState>,
}

impl PopupController {
    pub fn new(app: Option<Rc<SebTypeApp>>, event: EventLoopPtr, bus: BusPtr) -> Rc<Self> {
        Rc::new(Self {
            app: app.map(|a| Rc::downgrade(&a)).unwrap_or_default(),
            renderer: RefCell::new(CandidateRenderer::new()),
            state: RefCell::new(PopupControllerState {
                event,
                bus,
                #[cfg(has_system_libs)]
                portal_settings_slot: ptr::null_mut(),
                #[cfg(has_system_libs)]
                notice_timer: ptr::null_mut(),
                #[cfg(has_system_libs)]
                wayland_popup: None,
                #[cfg(has_system_libs)]
                x11_popup: None,
                showing_notice: false,
                active_backend: PopupBackend::Wayland,
                page_word: String::new(),
                keep_width: 0.0,
                expanded: ExpandedGridState::default(),
                expanded_items: Vec::new(),
                expanded_has_more: false,
                has_last_candidates: false,
                last_render_state: RenderState::default(),
                last_pill_state: PillState::default(),
                last_caret: CaretRect::default(),
            }),
        })
    }

    fn app(&self) -> Option<Rc<SebTypeApp>> {
        self.app.upgrade()
    }

    pub fn start(self: &Rc<Self>) {
        self.reload_config();

        if let Some(app) = self.app() {
            let pig_path = app.locate_asset("picnic-pig.png");
            if !pig_path.is_empty() {
                self.renderer.borrow_mut().load_pig_png(&pig_path);
            }

            let weak_reload = Rc::downgrade(self);
            app.add_config_reload_listener(Rc::new(move || {
                if let Some(s) = weak_reload.upgrade() {
                    s.reload_config();
                }
            }));

            let weak_restart = Rc::downgrade(self);
            app.add_restart_listener(Rc::new(move || {
                if let Some(s) = weak_restart.upgrade() {
                    s.hide(true);
                    s.reload_config();
                }
            }));

            let weak_dbg = Rc::downgrade(self);
            app.add_debug_info_contributor(Rc::new(move |out: &mut String| {
                if let Some(s) = weak_dbg.upgrade() {
                    let cfg = s.config();
                    let _ = writeln!(
                        out,
                        "popup_wayland={}",
                        if s.has_wayland_popup() {
                            "true"
                        } else {
                            "false"
                        }
                    );
                    let _ = writeln!(
                        out,
                        "popup_x11={}",
                        if s.has_x11_popup() { "true" } else { "false" }
                    );
                    let _ = writeln!(
                        out,
                        "popup_picnic={}",
                        if cfg.picnic { "true" } else { "false" }
                    );
                    let _ = writeln!(
                        out,
                        "popup_vertical={}",
                        if cfg.vertical { "true" } else { "false" }
                    );
                    let _ = writeln!(out, "popup_font_size={}", cfg.font_size);
                }
            }));

            if !app.options().headless && !self.state.borrow().event.is_null() {
                self.reconnect_x11();
            }
        }

        #[cfg(has_system_libs)]
        {
            let bus = self.state.borrow().bus;
            if !bus.is_null() {
                let mut slot: *mut sd_bus_slot = ptr::null_mut();
                // SAFETY: `bus` is a live `sd_bus*` and `stop()` unrefs `portal_settings_slot`.
                let r = unsafe {
                    sd_bus_match_signal(
                        bus,
                        &mut slot,
                        c"org.freedesktop.portal.Desktop".as_ptr(),
                        c"/org/freedesktop/portal/desktop".as_ptr(),
                        c"org.freedesktop.portal.Settings".as_ptr(),
                        c"SettingChanged".as_ptr(),
                        Some(Self::on_portal_setting_changed),
                        Rc::as_ptr(self) as *mut c_void,
                    )
                };
                if r >= 0 {
                    self.state.borrow_mut().portal_settings_slot = slot;
                }
            }
        }
    }

    pub fn stop(&self) {
        self.disarm_notice_timer();
        #[cfg(has_system_libs)]
        {
            let (wl_popup, x11_popup) = {
                let mut st = self.state.borrow_mut();
                // SAFETY: `notice_timer` and `portal_settings_slot` are owned handles or null.
                unsafe {
                    systemd::unref_event_source(&mut st.notice_timer);
                    systemd::unref_bus_slot(&mut st.portal_settings_slot);
                }
                (st.wayland_popup.take(), st.x11_popup.take())
            };
            if let Some(p) = wl_popup {
                p.set_click_callback(None);
                p.set_scroll_callback(None);
                p.set_scale_callback(None);
                p.hide();
            }
            if let Some(p) = x11_popup {
                p.stop();
            }
        }
    }

    #[cfg(has_system_libs)]
    pub fn set_wayland_popup(self: &Rc<Self>, popup: Option<Rc<WaylandPopup>>) {
        let prev = {
            let mut st = self.state.borrow_mut();
            let old = st.wayland_popup.take();
            st.wayland_popup = popup.clone();
            old
        };
        if let Some(old) = prev {
            old.set_click_callback(None);
            old.set_scroll_callback(None);
            old.set_scale_callback(None);
        }
        if let Some(p) = popup {
            let w_click = Rc::downgrade(self);
            p.set_click_callback(Some(Rc::new(move |x, y| {
                if let Some(s) = w_click.upgrade() {
                    s.handle_click(x, y);
                }
            })));
            let w_scroll = Rc::downgrade(self);
            p.set_scroll_callback(Some(Rc::new(move |next| {
                if let Some(s) = w_scroll.upgrade() {
                    s.handle_scroll(next);
                }
            })));
            let w_scale = Rc::downgrade(self);
            p.set_scale_callback(Some(Rc::new(move |scale| {
                if let Some(s) = w_scale.upgrade() {
                    s.handle_scale_changed(scale);
                }
            })));
        }
    }

    pub fn reconnect_x11(self: &Rc<Self>) {
        #[cfg(has_system_libs)]
        {
            let Some(app) = self.app() else {
                return;
            };
            let event = self.state.borrow().event;
            if app.options().headless || event.is_null() || self.has_x11_popup() {
                return;
            }
            let next = X11Popup::new(event);
            if next.start() {
                let w_click = Rc::downgrade(self);
                next.set_click_callback(Rc::new(move |x, y| {
                    if let Some(s) = w_click.upgrade() {
                        s.handle_click(x, y);
                    }
                }));
                let w_scroll = Rc::downgrade(self);
                next.set_scroll_callback(Rc::new(move |next_page| {
                    if let Some(s) = w_scroll.upgrade() {
                        s.handle_scroll(next_page);
                    }
                }));
                self.state.borrow_mut().x11_popup = Some(next);
            }
        }
    }

    pub fn has_x11_popup(&self) -> bool {
        #[cfg(has_system_libs)]
        {
            self.state
                .borrow()
                .x11_popup
                .as_ref()
                .map(|p| p.connected())
                .unwrap_or(false)
        }
        #[cfg(not(has_system_libs))]
        {
            false
        }
    }

    pub fn has_wayland_popup(&self) -> bool {
        #[cfg(has_system_libs)]
        {
            self.state
                .borrow()
                .wayland_popup
                .as_ref()
                .map(|p| p.is_ready())
                .unwrap_or(false)
        }
        #[cfg(not(has_system_libs))]
        {
            false
        }
    }

    pub fn config(&self) -> CandidateConfig {
        self.renderer.borrow().config()
    }

    pub fn with_renderer<R>(&self, f: impl FnOnce(&CandidateRenderer) -> R) -> R {
        f(&self.renderer.borrow())
    }

    pub fn with_renderer_mut<R>(&self, f: impl FnOnce(&mut CandidateRenderer) -> R) -> R {
        f(&mut self.renderer.borrow_mut())
    }

    pub fn reload_config(&self) {
        if let Some(app) = self.app() {
            let text = fs::read(app.settings_path())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            self.renderer
                .borrow_mut()
                .set_config(CandidateConfig::parse(&text));
        }
        if self.renderer.borrow().config().vertical {
            self.collapse(false);
        }
        self.renderer.borrow_mut().load_kde_colors_from_disk(None);
        #[cfg(has_system_libs)]
        {
            let x11 = self.state.borrow().x11_popup.clone();
            if let Some(p) = x11 {
                if p.connected() {
                    p.refresh_scale();
                }
            }
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.state.borrow().expanded.active()
    }

    pub fn collapse(&self, clear_swallow: bool) {
        let mut st = self.state.borrow_mut();
        st.expanded.collapse(!clear_swallow);
        st.expanded_items.clear();
        st.expanded_has_more = false;
    }

    fn current_scale(&self, backend: PopupBackend) -> f32 {
        #[cfg(has_system_libs)]
        {
            let st = self.state.borrow();
            match backend {
                PopupBackend::Wayland => {
                    st.wayland_popup.as_ref().map(|p| p.scale()).unwrap_or(1.0)
                }
                PopupBackend::X11 => st.x11_popup.as_ref().map(|p| p.scale()).unwrap_or(1.0),
            }
        }
        #[cfg(not(has_system_libs))]
        {
            let _ = backend;
            1.0
        }
    }

    fn current_max_width(&self, backend: PopupBackend, caret: CaretRect, fallback: f32) -> f32 {
        #[cfg(has_system_libs)]
        {
            let st = self.state.borrow();
            match backend {
                PopupBackend::Wayland => st
                    .wayland_popup
                    .as_ref()
                    .map(|p| p.max_logical_width())
                    .unwrap_or(fallback),
                PopupBackend::X11 => st
                    .x11_popup
                    .as_ref()
                    .map(|p| p.monitor_logical_width(caret))
                    .unwrap_or(fallback),
            }
        }
        #[cfg(not(has_system_libs))]
        {
            let _ = (backend, caret);
            fallback
        }
    }

    fn is_backend_mapped(&self, backend: PopupBackend) -> bool {
        #[cfg(has_system_libs)]
        {
            let st = self.state.borrow();
            match backend {
                PopupBackend::Wayland => st
                    .wayland_popup
                    .as_ref()
                    .map(|p| p.is_mapped())
                    .unwrap_or(false),
                PopupBackend::X11 => st
                    .x11_popup
                    .as_ref()
                    .map(|p| p.is_mapped())
                    .unwrap_or(false),
            }
        }
        #[cfg(not(has_system_libs))]
        {
            let _ = backend;
            false
        }
    }

    fn present_buffer(&self, buf: &RenderedBuffer) {
        if buf.is_empty() {
            self.hide(true);
        } else {
            #[cfg(has_system_libs)]
            {
                let (backend, caret, wl_popup, x11_popup) = {
                    let st = self.state.borrow();
                    (
                        st.active_backend,
                        st.last_caret,
                        st.wayland_popup.clone(),
                        st.x11_popup.clone(),
                    )
                };
                if backend == PopupBackend::Wayland {
                    if let Some(x11) = x11_popup {
                        if x11.is_mapped() {
                            x11.hide();
                        }
                    }
                    if let Some(wl) = wl_popup {
                        if wl.is_ready() {
                            wl.present(buf);
                        }
                    }
                } else {
                    if let Some(wl) = wl_popup {
                        if wl.is_mapped() {
                            wl.hide();
                        }
                    }
                    if let Some(x11) = x11_popup {
                        if x11.connected() {
                            x11.present(buf, caret);
                        }
                    }
                }
            }
        }
    }

    fn enter_expanded(&self) {
        let Some(app) = self.app() else {
            return;
        };
        if !self.state.borrow().has_last_candidates || self.renderer.borrow().config().vertical {
            return;
        }
        let (ps, h) = app.with_core_mut(|c| (c.page_size().max(1), c.highlighted().max(0)));
        let collapsed_start = (h / ps) * ps;
        let last_w = self.renderer.borrow().last_layout().width;
        {
            let mut st = self.state.borrow_mut();
            let locked_w = if last_w > 0.0 { last_w } else { st.keep_width };
            st.expanded.enter(collapsed_start, h, locked_w);
        }
        self.refresh_expanded(false);
    }

    fn refresh_expanded(&self, preserve_window: bool) {
        let Some(app) = self.app() else {
            return;
        };
        if !self.state.borrow().expanded.active() {
            return;
        }

        if !preserve_window {
            let (page_start, fetch_count, locked_w) = {
                let st = self.state.borrow();
                (
                    st.expanded.page_start(),
                    st.expanded.fetch_count(),
                    st.expanded.locked_width(),
                )
            };
            let (mut items, mut has_more) =
                app.with_core_mut(|c| c.candidate_window(page_start, fetch_count));
            if items.is_empty() && page_start > 0 {
                self.state.borrow_mut().expanded.enter(0, 0, locked_w);
                let fetch2 = self.state.borrow().expanded.fetch_count();
                let (it2, hm2) = app.with_core_mut(|c| c.candidate_window(0, fetch2));
                items = it2;
                has_more = hm2;
            }
            if items.is_empty() {
                self.collapse(false);
                app.update(None, false);
                return;
            }
            let mut st = self.state.borrow_mut();
            st.expanded.set_fetch_result(items.len() as i32, has_more);
            st.expanded_items = items;
            st.expanded_has_more = has_more;
        }

        let (backend, caret) = {
            let st = self.state.borrow();
            (st.active_backend, st.last_caret)
        };
        let scale = self.current_scale(backend);

        let mut buf = RenderedBuffer::default();
        for _ in 0..8 {
            let max_w_fallback = self.state.borrow().last_render_state.max_width;
            let max_w = self.current_max_width(backend, caret, max_w_fallback);

            let render_state = {
                let st = self.state.borrow();
                let mut rs = st.last_render_state.clone();
                rs.expanded = true;
                rs.max_rows = EXPANDED_ROWS;
                rs.forced_cols = st.expanded.forced_cols();
                rs.keep_width = st.expanded.locked_width();
                rs.max_width = max_w;
                rs.page.items = st.expanded_items.clone();
                rs.page.labels.clear();
                rs.page.cursor = st.expanded.cursor();
                rs.page.has_prev = st.expanded.has_prev();
                rs.page.has_next = st.expanded_has_more;
                rs
            };

            buf = self.renderer.borrow_mut().render_candidates_with_resolver(
                &render_state,
                scale,
                Some(|m: &ExpandedGridMetrics| {
                    let mut st = self.state.borrow_mut();
                    if st.expanded.needs_backward_align(m.visible_count) {
                        0
                    } else {
                        st.expanded.apply_metrics(m)
                    }
                }),
            );

            let visible_cells = self.renderer.borrow().last_layout().cells.len() as i32;
            let done = {
                let mut st = self.state.borrow_mut();
                let trim = st.expanded.align_backward_trim(visible_cells);
                if trim <= 0 || trim as usize >= st.expanded_items.len() {
                    true
                } else {
                    st.expanded_items.drain(0..(trim as usize));
                    false
                }
            };
            if done {
                break;
            }
        }
        self.present_buffer(&buf);
    }

    pub fn handle_key(&self, key: &Key) -> bool {
        let Some(app) = self.app() else {
            return false;
        };
        let needs_check = {
            let st = self.state.borrow();
            st.expanded.active() || st.expanded.has_swallowed()
        };
        if !needs_check {
            return false;
        }
        let metrics = self.renderer.borrow().last_layout().expanded_metrics();
        let page_size = app.with_core_mut(|c| c.page_size());
        let res = self
            .state
            .borrow_mut()
            .expanded
            .handle_key(key, &metrics, page_size);
        match res.kind {
            ExpandedKeyKind::PassThrough => {
                if !key.release && !is_modifier(key.sym) {
                    self.collapse(false);
                }
                false
            }
            ExpandedKeyKind::Swallow => true,
            ExpandedKeyKind::Redraw => {
                self.refresh_expanded(true);
                true
            }
            ExpandedKeyKind::FetchPage => {
                self.refresh_expanded(false);
                true
            }
            ExpandedKeyKind::SelectGlobal => {
                self.collapse(false);
                app.with_core_mut(|c| c.select_expanded_candidate(res.global_index));
                app.update(None, false);
                true
            }
            ExpandedKeyKind::Collapse => {
                if res.global_index >= 0 {
                    app.with_core_mut(|c| c.highlight_candidate(res.global_index));
                }
                self.collapse(false);
                app.update(None, false);
                true
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_update(
        &self,
        backend: PopupBackend,
        update: &PanelUpdate,
        lang: Lang,
        ui_lang: Lang,
        traditional: bool,
        icon: &str,
        caret: CaretRect,
    ) {
        let has_candidates = !update.page.is_empty()
            || (update.preedit_in_panel && !update.preedit.is_empty())
            || !update.aux.is_empty();
        let has_notice = !update.notice.is_empty();

        if !has_candidates && !has_notice {
            self.collapse(false);
            if !self.state.borrow().showing_notice {
                self.hide_popup(false);
            }
            return;
        }

        {
            let mut st = self.state.borrow_mut();
            st.active_backend = backend;
            st.last_caret = caret;
        }

        let scale = self.current_scale(backend);
        let max_width = self.current_max_width(backend, caret, 1200.0);

        let buf = if has_candidates {
            self.disarm_notice_timer();
            self.state.borrow_mut().showing_notice = false;

            let mut segs: Vec<String> = Vec::with_capacity(update.preedit.segments.len());
            let mut hi = -1i32;
            for seg in &update.preedit.segments {
                if seg.highlight {
                    hi = segs.len() as i32;
                }
                segs.push(seg.text.clone());
            }
            let word = page_word(&segs, hi, matches!(lang, Lang::Chinese | Lang::Wubi));

            let expanded_active = self.state.borrow().expanded.active();
            if expanded_active {
                let vertical = self.renderer.borrow().config().vertical;
                let same_word = self.state.borrow().page_word == word;
                if update.page.is_empty() || vertical || !same_word {
                    self.collapse(false);
                } else {
                    {
                        let mut st = self.state.borrow_mut();
                        st.last_render_state.preedit = update.preedit.clone();
                        st.last_render_state.preedit_in_panel = update.preedit_in_panel;
                        st.last_render_state.aux = update.aux.clone();
                        st.last_render_state.lang = lang;
                        st.last_render_state.ui_lang = ui_lang;
                        st.last_render_state.traditional = traditional;
                        st.last_render_state.max_width = max_width;
                    }
                    self.refresh_expanded(false);
                    return;
                }
            }

            let already_visible = self.is_backend_mapped(backend);
            let keep_w = {
                let st = self.state.borrow();
                if already_visible && st.has_last_candidates && word == st.page_word {
                    st.keep_width
                } else {
                    0.0
                }
            };

            let render_state = RenderState {
                preedit: update.preedit.clone(),
                preedit_in_panel: update.preedit_in_panel,
                aux: update.aux.clone(),
                page: update.page.clone(),
                lang,
                ui_lang,
                traditional,
                keep_width: keep_w,
                max_width,
                expanded: false,
                max_rows: EXPANDED_ROWS,
                forced_cols: 0,
            };

            let rendered = self
                .renderer
                .borrow_mut()
                .render_candidates(&render_state, scale);
            let layout_w = self.renderer.borrow().last_layout().width;
            {
                let mut st = self.state.borrow_mut();
                st.page_word = word;
                st.keep_width = layout_w;
                st.has_last_candidates = true;
                st.last_render_state = render_state;
            }
            rendered
        } else {
            self.collapse(false);
            // Suppress floating language switch pills when X11 client provided no caret coordinates (#446/#717).
            if backend == PopupBackend::X11 && !caret.valid {
                self.hide(true);
                return;
            }
            let pill = PillState {
                text: update.notice.clone(),
                icon: icon.to_string(),
                lang,
                ui_lang,
            };
            let rendered = self.renderer.borrow_mut().render_pill(&pill, scale);
            {
                let mut st = self.state.borrow_mut();
                st.has_last_candidates = false;
                st.page_word.clear();
                st.keep_width = 0.0;
                st.last_pill_state = pill;
                st.showing_notice = true;
            }
            self.arm_notice_timer();
            rendered
        };

        self.present_buffer(&buf);
    }

    pub fn reposition_x11(&self, caret: CaretRect) {
        self.state.borrow_mut().last_caret = caret;
        #[cfg(has_system_libs)]
        {
            let (is_x11, x11_popup) = {
                let st = self.state.borrow();
                (st.active_backend == PopupBackend::X11, st.x11_popup.clone())
            };
            if is_x11 {
                if let Some(p) = x11_popup {
                    if p.is_mapped() {
                        p.reposition(caret);
                    }
                }
            }
        }
    }

    fn hide_popup(&self, clear_swallow: bool) {
        self.disarm_notice_timer();
        self.collapse(clear_swallow);
        #[cfg(has_system_libs)]
        let (wl_popup, x11_popup) = {
            let mut st = self.state.borrow_mut();
            st.showing_notice = false;
            st.has_last_candidates = false;
            st.page_word.clear();
            st.keep_width = 0.0;
            (st.wayland_popup.clone(), st.x11_popup.clone())
        };
        #[cfg(not(has_system_libs))]
        {
            let mut st = self.state.borrow_mut();
            st.showing_notice = false;
            st.has_last_candidates = false;
            st.page_word.clear();
            st.keep_width = 0.0;
        }
        #[cfg(has_system_libs)]
        {
            if let Some(wl) = wl_popup {
                wl.hide();
            }
            if let Some(x11) = x11_popup {
                x11.hide();
            }
        }
    }

    pub fn hide(&self, _immediate: bool) {
        self.hide_popup(true);
    }

    pub fn hide_notice(&self) {
        if self.state.borrow().showing_notice {
            self.hide_popup(false);
        }
    }

    pub fn handle_click(&self, logical_x: f32, logical_y: f32) {
        let Some(app) = self.app() else {
            return;
        };
        if self.state.borrow().showing_notice {
            return;
        }
        let (at, visible, grid_cols) = {
            let r = self.renderer.borrow();
            let l = r.last_layout();
            (
                l.hit(logical_x, logical_y),
                l.cells.len() as i32,
                l.grid_cols,
            )
        };
        if at == CandidateLayout::HIT_EXPAND {
            let was_expanded = self.state.borrow().expanded.active();
            if !was_expanded {
                self.enter_expanded();
            } else {
                let global_cur = self.state.borrow().expanded.global_cursor();
                self.collapse(false);
                if global_cur >= 0 {
                    app.with_core_mut(|c| c.highlight_candidate(global_cur));
                }
                app.update(None, false);
            }
            return;
        }
        if self.state.borrow().expanded.active() {
            if at >= 0 {
                let global_idx = self.state.borrow().expanded.page_start() + at;
                self.collapse(false);
                app.with_core_mut(|c| c.select_expanded_candidate(global_idx));
                app.update(None, false);
            } else if at == CandidateLayout::HIT_PREV || at == CandidateLayout::HIT_NEXT {
                let page_size = app.with_core_mut(|c| c.page_size());
                let moved = {
                    let mut st = self.state.borrow_mut();
                    if at == CandidateLayout::HIT_NEXT {
                        st.expanded.page_next(visible, grid_cols)
                    } else {
                        st.expanded.page_prev(visible, page_size)
                    }
                };
                if moved {
                    self.refresh_expanded(false);
                }
            }
            return;
        }
        if at >= 0 {
            app.with_core_mut(|c| c.select(at));
            app.update(None, false);
        } else if at == CandidateLayout::HIT_PREV || at == CandidateLayout::HIT_NEXT {
            app.with_core_mut(|c| c.change_page(at == CandidateLayout::HIT_NEXT));
            app.update(None, false);
        }
    }

    pub fn handle_scroll(&self, next_page: bool) {
        let Some(app) = self.app() else {
            return;
        };
        if self.state.borrow().showing_notice {
            return;
        }
        let (visible, grid_cols, has_next, has_prev) = {
            let r = self.renderer.borrow();
            let l = r.last_layout();
            (l.cells.len() as i32, l.grid_cols, l.has_next, l.has_prev)
        };
        if self.state.borrow().expanded.active() {
            let page_size = app.with_core_mut(|c| c.page_size());
            let moved = {
                let mut st = self.state.borrow_mut();
                if next_page {
                    st.expanded.page_next(visible, grid_cols)
                } else {
                    st.expanded.page_prev(visible, page_size)
                }
            };
            if moved {
                self.refresh_expanded(false);
            }
            return;
        }
        if if next_page { has_next } else { has_prev } {
            app.with_core_mut(|c| c.change_page(next_page));
            app.update(None, false);
        }
    }

    #[cfg(has_system_libs)]
    fn handle_scale_changed(&self, new_scale: f32) {
        let (wl_popup, expanded_active, has_last, showing_notice) = {
            let st = self.state.borrow();
            if st.active_backend != PopupBackend::Wayland {
                return;
            }
            let Some(wl) = st.wayland_popup.clone() else {
                return;
            };
            if !wl.is_mapped() {
                return;
            }
            (
                wl,
                st.expanded.active(),
                st.has_last_candidates,
                st.showing_notice,
            )
        };
        if expanded_active {
            self.refresh_expanded(true);
            return;
        }
        let buf = if has_last {
            let mut render_state = self.state.borrow().last_render_state.clone();
            render_state.keep_width = 0.0;
            render_state.max_width = wl_popup.max_logical_width();
            let rendered = self
                .renderer
                .borrow_mut()
                .render_candidates(&render_state, new_scale);
            self.state.borrow_mut().keep_width = self.renderer.borrow().last_layout().width;
            rendered
        } else if showing_notice {
            let pill = self.state.borrow().last_pill_state.clone();
            self.renderer.borrow_mut().render_pill(&pill, new_scale)
        } else {
            RenderedBuffer::default()
        };
        if !buf.is_empty() {
            wl_popup.present(&buf);
        }
    }

    fn arm_notice_timer(&self) {
        #[cfg(has_system_libs)]
        {
            let mut st = self.state.borrow_mut();
            if st.event.is_null() {
                return;
            }
            let mut now_us: u64 = 0;
            // SAFETY: `st.event` is live and `stop()` unrefs `notice_timer` before drop.
            unsafe {
                sd_event_now(st.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
                if st.notice_timer.is_null() {
                    let mut src: *mut sd_event_source = ptr::null_mut();
                    let r = sd_event_add_time(
                        st.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us.saturating_add(NOTICE_DURATION_US),
                        10_000,
                        Some(Self::on_notice_timeout),
                        (self as *const Self) as *mut c_void,
                    );
                    if r >= 0 {
                        st.notice_timer = src;
                    }
                } else {
                    sd_event_source_set_time(
                        st.notice_timer,
                        now_us.saturating_add(NOTICE_DURATION_US),
                    );
                    sd_event_source_set_enabled(st.notice_timer, SD_EVENT_ONESHOT);
                }
            }
        }
    }

    fn disarm_notice_timer(&self) {
        #[cfg(has_system_libs)]
        {
            let timer = self.state.borrow().notice_timer;
            if !timer.is_null() {
                // SAFETY: `timer` is a live `sd_event_source*`.
                unsafe {
                    sd_event_source_set_enabled(timer, SD_EVENT_OFF);
                }
            }
        }
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_notice_timeout(
        _src: *mut sd_event_source,
        _usec: u64,
        userdata: *mut c_void,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        this.hide_notice();
        0
    }

    #[cfg(has_system_libs)]
    unsafe extern "C" fn on_portal_setting_changed(
        m: *mut sd_bus_message,
        userdata: *mut c_void,
        _err: *mut sd_bus_error,
    ) -> c_int {
        let this = &*(userdata as *const Self);
        let mut ns: *const c_char = ptr::null();
        let mut key: *const c_char = ptr::null();
        let r = sd_bus_message_read(
            m,
            c"ss".as_ptr(),
            &mut ns as *mut *const c_char,
            &mut key as *mut *const c_char,
        );
        if r >= 0 && !ns.is_null() && !key.is_null() {
            let ns_str = CStr::from_ptr(ns).to_string_lossy();
            let key_str = CStr::from_ptr(key).to_string_lossy();
            if ns_str == "org.freedesktop.appearance"
                && (key_str == "color-scheme" || key_str == "accent-color")
            {
                this.renderer.borrow_mut().load_kde_colors_from_disk(None);
            }
        }
        0
    }
}

impl Drop for PopupController {
    fn drop(&mut self) {
        self.stop();
    }
}
