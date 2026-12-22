// SebType C ABI bridge over pure-Rust sebtype-core, sebtype-pinyin, sebtype-wubi,
// sebtype-japanese, and sebtype-lm (#870). Zero third-party crates. Apache-2.0, SebType.

use std::ffi::{c_char, c_void, CStr};
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sebtype_core::{
    chinese_scheme_id, keycap, lang_id, lang_name, pack_expanded_grid, system_language, Candidate,
    ChineseScheme, Chore, Core, Edit, Engine, ExpandedGridMetrics, ExpandedGridState,
    ExpandedKeyKind, ExpandedPlacement, ExpandedRow, Field, Key, Keys, Lang, MenuItem,
    MenuItemKind, Page, Preedit, Readiness, RecentContext, Settings,
};
use sebtype_japanese::{
    make_japanese, with_japanese_model, JapaneseEngine, JapaneseModelBase, JapaneseModelPaths,
    JapanesePaths,
};
use sebtype_lm::ZhLm;
use sebtype_pinyin::{make_pinyin, with_chinese_model, ChineseModelPaths, PinyinPaths};
use sebtype_wubi::{make_wubi, WubiPaths};

// --- Enums (ABI-matched to include/sebtype_capi.h) ---

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeLang {
    English = 0,
    Chinese = 1,
    Japanese = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeField {
    Text = 0,
    Plain = 1,
    Number = 2,
    Phone = 3,
    Password = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeKeys {
    Kana = 0,
    Letters = 1,
    Symbols = 2,
    NineKey = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeReadiness {
    Ready = 0,
    Preparing = 1,
    Unavailable = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeChineseScheme {
    Pinyin = 0,
    Wubi86 = 1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeChore {
    Deploy = 0,
    ReloadJapanese = 1,
    Save = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeMenuItemKind {
    Language = 0,
    Switch = 1,
    Separator = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeExpandedPlacement {
    Keep = 0,
    First = 1,
    Last = 2,
    TopRowNearestX = 3,
    BottomRowNearestX = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SebtypeExpandedKeyKind {
    PassThrough = 0,
    Swallow = 1,
    Redraw = 2,
    FetchPage = 3,
    SelectGlobal = 4,
    Collapse = 5,
}

// --- Value & owned FFI structs ---

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeString {
    pub data: *mut c_char,
    pub len: usize,
}

impl Default for SebtypeString {
    fn default() -> Self {
        Self {
            data: ptr::null_mut(),
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeKey {
    pub sym: u32,
    pub mods: u32,
    pub release: bool,
    pub x: i32,
    pub y: i32,
    pub repeat: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SebtypeEdit {
    pub delete_before: i32,
    pub delete_after: i32,
    pub cursor: i32,
    pub recompose: bool,
    pub compose_before: i32,
    pub compose_after: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeSegment {
    pub text: SebtypeString,
    pub underline: bool,
    pub highlight: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypePreedit {
    pub segments: *mut SebtypeSegment,
    pub len: usize,
    pub cursor: i32,
}

impl Default for SebtypePreedit {
    fn default() -> Self {
        Self {
            segments: ptr::null_mut(),
            len: 0,
            cursor: -1,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeCandidate {
    pub text: SebtypeString,
    pub comment: SebtypeString,
    pub learned: bool,
    pub sentence: bool,
    pub partial: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeCandidateList {
    pub items: *mut SebtypeCandidate,
    pub len: usize,
}

impl Default for SebtypeCandidateList {
    fn default() -> Self {
        Self {
            items: ptr::null_mut(),
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypePage {
    pub items: *mut SebtypeCandidate,
    pub items_len: usize,
    pub labels: *mut SebtypeString,
    pub labels_len: usize,
    pub cursor: i32,
    pub has_prev: bool,
    pub has_next: bool,
}

impl Default for SebtypePage {
    fn default() -> Self {
        Self {
            items: ptr::null_mut(),
            items_len: 0,
            labels: ptr::null_mut(),
            labels_len: 0,
            cursor: -1,
            has_prev: false,
            has_next: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeMenuItem {
    pub kind: SebtypeMenuItemKind,
    pub label: SebtypeString,
    pub icon: SebtypeString,
    pub checked: bool,
    pub lang: SebtypeLang,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeMenu {
    pub items: *mut SebtypeMenuItem,
    pub len: usize,
}

impl Default for SebtypeMenu {
    fn default() -> Self {
        Self {
            items: ptr::null_mut(),
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeSettings {
    pub languages: [SebtypeLang; 3],
    pub languages_len: usize,
    pub traditional: i8,
    pub full_width_punctuation: i8,
    pub emoji: i8,
    pub fuzzy_pinyin: u16,
    pub chinese_scheme: SebtypeChineseScheme,
    pub half_width_space: i8,
    pub pinyin_row: bool,
    pub page_size: i32,
    pub learning: bool,
    pub commit_on_switch: bool,
    pub autocorrect: bool,
    pub double_space_period: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SebtypeExpandedRow {
    pub start: i32,
    pub end: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SebtypeExpandedGridCell {
    pub row: i32,
    pub col: i32,
    pub span: i32,
    pub left: f32,
    pub right: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeExpandedGridLayout {
    pub cols: i32,
    pub col_left: *mut f32,
    pub col_right: *mut f32,
    pub cols_len: usize,
    pub rows: *mut SebtypeExpandedRow,
    pub rows_len: usize,
    pub cells: *mut SebtypeExpandedGridCell,
    pub cells_len: usize,
}

impl Default for SebtypeExpandedGridLayout {
    fn default() -> Self {
        Self {
            cols: 1,
            col_left: ptr::null_mut(),
            col_right: ptr::null_mut(),
            cols_len: 0,
            rows: ptr::null_mut(),
            rows_len: 0,
            cells: ptr::null_mut(),
            cells_len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeExpandedGridMetricsView {
    pub visible_count: i32,
    pub grid_cols: i32,
    pub rows: *const SebtypeExpandedRow,
    pub rows_len: usize,
    pub cell_center_x: *const f32,
    pub cell_center_x_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeExpandedKeyResult {
    pub kind: SebtypeExpandedKeyKind,
    pub global_index: i32,
}

impl Default for SebtypeExpandedKeyResult {
    fn default() -> Self {
        Self {
            kind: SebtypeExpandedKeyKind::PassThrough,
            global_index: -1,
        }
    }
}

// --- Callbacks & config structs ---

pub type SebtypeEngineFactoryFn = Option<unsafe extern "C" fn(SebtypeLang, *mut c_void) -> *mut SebtypeEngine>;
pub type SebtypeDropFn = Option<unsafe extern "C" fn(*mut c_void)>;
pub type SebtypeReadyFn = Option<unsafe extern "C" fn(*mut c_void)>;
pub type SebtypeChoreFn = Option<unsafe extern "C" fn(*mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypePinyinConfig {
    pub dict_file: *const c_char,
    pub dict_offset: i64,
    pub dict_length: i64,
    pub user_dir: *const c_char,
    pub touch: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeChineseModelConfig {
    pub model: *const c_char,
    pub threads: i32,
    pub rank_delay_ms: u32,
    pub synchronous: bool,
    pub beam: i32,
    pub readings: *const c_char,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub score_count: i32,
    pub max_gen_syllables: i32,
    pub model_offset: i64,
    pub model_length: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeWubiConfig {
    pub dict_file: *const c_char,
    pub dict_offset: i64,
    pub dict_length: i64,
    pub user_dir: *const c_char,
    pub lm_model_path: *const c_char,
    pub lm_threads: i32,
    pub lm_polling: bool,
    pub lm_model_offset: i64,
    pub lm_model_length: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeJapaneseConfig {
    pub dict_file: *const c_char,
    pub dict_offset: i64,
    pub dict_length: i64,
    pub user_dir: *const c_char,
    pub legacy_mozc_dir: *const c_char,
    pub touch: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SebtypeJapaneseModelConfig {
    pub model: *const c_char,
    pub threads: i32,
    pub rank_delay_ms: u32,
    pub synchronous: bool,
    pub require_model: bool,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub beam: i32,
    pub score_count: i32,
    pub model_offset: i64,
    pub model_length: i64,
}

// --- Opaque handle definitions ---

enum EngineInner {
    Generic(Box<dyn Engine>),
    Japanese(Box<JapaneseEngine>),
}

impl EngineInner {
    fn into_boxed_engine(self) -> Box<dyn Engine> {
        match self {
            Self::Generic(e) => e,
            Self::Japanese(ja) => ja,
        }
    }

    fn as_engine_mut(&mut self) -> &mut dyn Engine {
        match self {
            Self::Generic(e) => e.as_mut(),
            Self::Japanese(ja) => ja.as_mut(),
        }
    }

    fn as_engine(&self) -> &dyn Engine {
        match self {
            Self::Generic(e) => e.as_ref(),
            Self::Japanese(ja) => ja.as_ref(),
        }
    }
}

pub struct SebtypeEngine {
    inner: EngineInner,
}

struct CallbackBox {
    cb: unsafe extern "C" fn(*mut c_void),
    userdata: *mut c_void,
    drop_fn: SebtypeDropFn,
}

// SAFETY: Callers pass thread-safe callbacks/userdata for ready and chore notifications.
unsafe impl Send for CallbackBox {}
unsafe impl Sync for CallbackBox {}

impl CallbackBox {
    fn call(&self) {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (self.cb)(self.userdata) }));
    }
}

impl Drop for CallbackBox {
    fn drop(&mut self) {
        if let Some(drop_fn) = self.drop_fn {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { drop_fn(self.userdata) }));
        }
    }
}

fn make_callback_box(
    cb: Option<unsafe extern "C" fn(*mut c_void)>,
    userdata: *mut c_void,
    drop_fn: SebtypeDropFn,
) -> Option<CallbackBox> {
    if let Some(f) = cb {
        Some(CallbackBox {
            cb: f,
            userdata,
            drop_fn,
        })
    } else {
        if let Some(d) = drop_fn {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { d(userdata) }));
        }
        None
    }
}

struct FactoryGuard {
    factory: unsafe extern "C" fn(SebtypeLang, *mut c_void) -> *mut SebtypeEngine,
    userdata: *mut c_void,
    drop_fn: SebtypeDropFn,
}

// SAFETY: Factory callback and userdata are owned by Core and invoked synchronously on Core's thread.
unsafe impl Send for FactoryGuard {}

impl FactoryGuard {
    fn invoke(&self, lang: Lang) -> Option<Box<dyn Engine>> {
        let raw = unsafe { (self.factory)(lang_to_c(lang), self.userdata) };
        if raw.is_null() {
            None
        } else {
            Some(unsafe { Box::from_raw(raw) }.inner.into_boxed_engine())
        }
    }
}

impl Drop for FactoryGuard {
    fn drop(&mut self) {
        if let Some(drop_fn) = self.drop_fn {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { drop_fn(self.userdata) }));
        }
    }
}

pub struct SebtypeCore {
    core: Core,
    pending_chore: Arc<Mutex<Option<CallbackBox>>>,
}

pub struct SebtypeExpandedGrid {
    state: ExpandedGridState,
}

/// Minimal stub engine for unit tests (e.g. tray menu state transitions without dict assets).
#[derive(Default)]
struct StubEngine {
    latin: bool,
    alt: bool,
}

impl Engine for StubEngine {
    fn key(&mut self, _key: &Key) -> bool {
        false
    }
    fn take_commit(&mut self) -> String {
        String::new()
    }
    fn preedit(&mut self) -> Preedit {
        Preedit::default()
    }
    fn composing(&mut self) -> bool {
        false
    }
    fn flush(&mut self) {}
    fn clear(&mut self) {}
    fn latin(&mut self) -> bool {
        self.latin
    }
    fn set_latin(&mut self, on: bool) {
        self.latin = on;
    }
    fn alternate(&mut self) -> bool {
        self.alt
    }
    fn set_alternate(&mut self, on: bool) {
        self.alt = on;
    }
}

// --- Conversion & allocation helpers ---

fn ffi_guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

fn alloc_string(s: &str) -> SebtypeString {
    if s.is_empty() {
        return SebtypeString::default();
    }
    let len = s.len();
    let mut buf = Vec::with_capacity(len + 1);
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    let boxed = buf.into_boxed_slice();
    let data = Box::into_raw(boxed) as *mut c_char;
    SebtypeString { data, len }
}

unsafe fn free_string_raw(s: SebtypeString) {
    if !s.data.is_null() {
        let slice = ptr::slice_from_raw_parts_mut(s.data as *mut u8, s.len + 1);
        drop(Box::from_raw(slice));
    }
}

fn alloc_boxed_slice<T>(mut v: Vec<T>) -> (*mut T, usize) {
    if v.is_empty() {
        return (ptr::null_mut(), 0);
    }
    v.shrink_to_fit();
    let len = v.len();
    let boxed = v.into_boxed_slice();
    let ptr = Box::into_raw(boxed) as *mut T;
    (ptr, len)
}

unsafe fn free_boxed_slice<T>(ptr: *mut T, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice = ptr::slice_from_raw_parts_mut(ptr, len);
        drop(Box::from_raw(slice));
    }
}

unsafe fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

unsafe fn bytes_to_string(ptr: *const c_char, len: usize) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    let slice = std::slice::from_raw_parts(ptr as *const u8, len);
    String::from_utf8_lossy(slice).into_owned()
}

fn lang_from_c(l: SebtypeLang) -> Lang {
    match l {
        SebtypeLang::English => Lang::English,
        SebtypeLang::Chinese => Lang::Chinese,
        SebtypeLang::Japanese => Lang::Japanese,
    }
}

fn lang_to_c(l: Lang) -> SebtypeLang {
    match l {
        Lang::English => SebtypeLang::English,
        Lang::Chinese => SebtypeLang::Chinese,
        Lang::Japanese => SebtypeLang::Japanese,
    }
}

fn field_from_c(f: SebtypeField) -> Field {
    match f {
        SebtypeField::Text => Field::Text,
        SebtypeField::Plain => Field::Plain,
        SebtypeField::Number => Field::Number,
        SebtypeField::Phone => Field::Phone,
        SebtypeField::Password => Field::Password,
    }
}

fn field_to_c(f: Field) -> SebtypeField {
    match f {
        Field::Text => SebtypeField::Text,
        Field::Plain => SebtypeField::Plain,
        Field::Number => SebtypeField::Number,
        Field::Phone => SebtypeField::Phone,
        Field::Password => SebtypeField::Password,
    }
}

fn keys_from_c(k: SebtypeKeys) -> Keys {
    match k {
        SebtypeKeys::Kana => Keys::Kana,
        SebtypeKeys::Letters => Keys::Letters,
        SebtypeKeys::Symbols => Keys::Symbols,
        SebtypeKeys::NineKey => Keys::NineKey,
    }
}

fn readiness_to_c(r: Readiness) -> SebtypeReadiness {
    match r {
        Readiness::Ready => SebtypeReadiness::Ready,
        Readiness::Preparing => SebtypeReadiness::Preparing,
        Readiness::Unavailable => SebtypeReadiness::Unavailable,
    }
}

fn scheme_from_c(s: SebtypeChineseScheme) -> ChineseScheme {
    match s {
        SebtypeChineseScheme::Pinyin => ChineseScheme::Pinyin,
        SebtypeChineseScheme::Wubi86 => ChineseScheme::Wubi86,
    }
}

fn scheme_to_c(s: ChineseScheme) -> SebtypeChineseScheme {
    match s {
        ChineseScheme::Pinyin => SebtypeChineseScheme::Pinyin,
        ChineseScheme::Wubi86 => SebtypeChineseScheme::Wubi86,
    }
}

fn chore_from_c(c: SebtypeChore) -> Chore {
    match c {
        SebtypeChore::Deploy => Chore::Deploy,
        SebtypeChore::ReloadJapanese => Chore::ReloadJapanese,
        SebtypeChore::Save => Chore::Save,
    }
}

fn key_from_c(k: SebtypeKey) -> Key {
    Key {
        sym: k.sym,
        mods: k.mods,
        release: k.release,
        x: k.x,
        y: k.y,
        repeat: k.repeat,
    }
}

fn edit_to_c(e: Edit) -> SebtypeEdit {
    SebtypeEdit {
        delete_before: e.delete_before,
        delete_after: e.delete_after,
        cursor: e.cursor,
        recompose: e.recompose,
        compose_before: e.compose_before,
        compose_after: e.compose_after,
    }
}

fn opt_bool_to_c(v: Option<bool>) -> i8 {
    match v {
        None => -1,
        Some(false) => 0,
        Some(true) => 1,
    }
}

fn opt_bool_from_c(v: i8) -> Option<bool> {
    if v < 0 {
        None
    } else {
        Some(v != 0)
    }
}

fn settings_to_c(s: &Settings) -> SebtypeSettings {
    let mut languages = [SebtypeLang::English; 3];
    let n = s.languages.len().min(3);
    for (i, &l) in s.languages.iter().take(n).enumerate() {
        languages[i] = lang_to_c(l);
    }
    SebtypeSettings {
        languages,
        languages_len: n,
        traditional: opt_bool_to_c(s.traditional),
        full_width_punctuation: opt_bool_to_c(s.full_width_punctuation),
        emoji: opt_bool_to_c(s.emoji),
        fuzzy_pinyin: s.fuzzy_pinyin,
        chinese_scheme: scheme_to_c(s.chinese_scheme),
        half_width_space: opt_bool_to_c(s.half_width_space),
        pinyin_row: s.pinyin_row,
        page_size: s.page_size,
        learning: s.learning,
        commit_on_switch: s.commit_on_switch,
        autocorrect: s.autocorrect,
        double_space_period: s.double_space_period,
    }
}

fn settings_from_c(c: &SebtypeSettings) -> Settings {
    let n = c.languages_len.min(3);
    let mut languages = Vec::with_capacity(n.max(1));
    for &l in c.languages.iter().take(n) {
        let lang = lang_from_c(l);
        if !languages.contains(&lang) {
            languages.push(lang);
        }
    }
    if languages.is_empty() {
        languages.push(Lang::English);
    }
    Settings {
        languages,
        traditional: opt_bool_from_c(c.traditional),
        full_width_punctuation: opt_bool_from_c(c.full_width_punctuation),
        emoji: opt_bool_from_c(c.emoji),
        fuzzy_pinyin: c.fuzzy_pinyin,
        chinese_scheme: scheme_from_c(c.chinese_scheme),
        half_width_space: opt_bool_from_c(c.half_width_space),
        pinyin_row: c.pinyin_row,
        page_size: c.page_size.clamp(1, 128),
        learning: c.learning,
        commit_on_switch: c.commit_on_switch,
        autocorrect: c.autocorrect,
        double_space_period: c.double_space_period,
        english_words: Vec::new(),
    }
}

fn preedit_to_c(p: Preedit) -> SebtypePreedit {
    let segs: Vec<SebtypeSegment> = p
        .segments
        .into_iter()
        .map(|s| SebtypeSegment {
            text: alloc_string(&s.text),
            underline: s.underline,
            highlight: s.highlight,
        })
        .collect();
    let (segments, len) = alloc_boxed_slice(segs);
    SebtypePreedit {
        segments,
        len,
        cursor: p.cursor,
    }
}

fn candidate_to_c(c: Candidate) -> SebtypeCandidate {
    SebtypeCandidate {
        text: alloc_string(&c.text),
        comment: alloc_string(&c.comment),
        learned: c.learned,
        sentence: c.sentence,
        partial: c.partial,
    }
}

fn candidate_list_to_c(list: Vec<Candidate>) -> SebtypeCandidateList {
    let items: Vec<SebtypeCandidate> = list.into_iter().map(candidate_to_c).collect();
    let (items, len) = alloc_boxed_slice(items);
    SebtypeCandidateList { items, len }
}

fn page_to_c(p: Page) -> SebtypePage {
    let items_vec: Vec<SebtypeCandidate> = p.items.into_iter().map(candidate_to_c).collect();
    let labels_vec: Vec<SebtypeString> = p.labels.iter().map(|s| alloc_string(s)).collect();
    let (items, items_len) = alloc_boxed_slice(items_vec);
    let (labels, labels_len) = alloc_boxed_slice(labels_vec);
    SebtypePage {
        items,
        items_len,
        labels,
        labels_len,
        cursor: p.cursor,
        has_prev: p.has_prev,
        has_next: p.has_next,
    }
}

fn menu_to_c(m: Vec<MenuItem>) -> SebtypeMenu {
    let items_vec: Vec<SebtypeMenuItem> = m
        .into_iter()
        .map(|item| SebtypeMenuItem {
            kind: match item.kind {
                MenuItemKind::Language => SebtypeMenuItemKind::Language,
                MenuItemKind::Switch => SebtypeMenuItemKind::Switch,
                MenuItemKind::Separator => SebtypeMenuItemKind::Separator,
            },
            label: alloc_string(&item.label),
            icon: alloc_string(&item.icon),
            checked: item.checked,
            lang: lang_to_c(item.lang),
        })
        .collect();
    let (items, len) = alloc_boxed_slice(items_vec);
    SebtypeMenu { items, len }
}

unsafe fn metrics_from_view(view: *const SebtypeExpandedGridMetricsView) -> ExpandedGridMetrics {
    if view.is_null() {
        return ExpandedGridMetrics::default();
    }
    let v = &*view;
    let rows = if v.rows.is_null() || v.rows_len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(v.rows, v.rows_len)
            .iter()
            .map(|r| ExpandedRow {
                start: r.start,
                end: r.end,
            })
            .collect()
    };
    let cell_center_x = if v.cell_center_x.is_null() || v.cell_center_x_len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(v.cell_center_x, v.cell_center_x_len).to_vec()
    };
    ExpandedGridMetrics {
        visible_count: v.visible_count,
        grid_cols: v.grid_cols,
        rows,
        cell_center_x,
    }
}

// --- Memory release functions ---

#[no_mangle]
pub unsafe extern "C" fn sebtype_string_free(s: SebtypeString) {
    ffi_guard((), || free_string_raw(s));
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_preedit_free(preedit: SebtypePreedit) {
    ffi_guard((), || {
        if !preedit.segments.is_null() && preedit.len > 0 {
            let slice = std::slice::from_raw_parts(preedit.segments, preedit.len);
            for seg in slice {
                free_string_raw(seg.text);
            }
            free_boxed_slice(preedit.segments, preedit.len);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_candidate_list_free(list: SebtypeCandidateList) {
    ffi_guard((), || {
        if !list.items.is_null() && list.len > 0 {
            let slice = std::slice::from_raw_parts(list.items, list.len);
            for item in slice {
                free_string_raw(item.text);
                free_string_raw(item.comment);
            }
            free_boxed_slice(list.items, list.len);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_page_free(page: SebtypePage) {
    ffi_guard((), || {
        if !page.items.is_null() && page.items_len > 0 {
            let slice = std::slice::from_raw_parts(page.items, page.items_len);
            for item in slice {
                free_string_raw(item.text);
                free_string_raw(item.comment);
            }
            free_boxed_slice(page.items, page.items_len);
        }
        if !page.labels.is_null() && page.labels_len > 0 {
            let slice = std::slice::from_raw_parts(page.labels, page.labels_len);
            for &lbl in slice {
                free_string_raw(lbl);
            }
            free_boxed_slice(page.labels, page.labels_len);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_menu_free(menu: SebtypeMenu) {
    ffi_guard((), || {
        if !menu.items.is_null() && menu.len > 0 {
            let slice = std::slice::from_raw_parts(menu.items, menu.len);
            for item in slice {
                free_string_raw(item.label);
                free_string_raw(item.icon);
            }
            free_boxed_slice(menu.items, menu.len);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_layout_free(layout: SebtypeExpandedGridLayout) {
    ffi_guard((), || {
        free_boxed_slice(layout.col_left, layout.cols_len);
        free_boxed_slice(layout.col_right, layout.cols_len);
        free_boxed_slice(layout.rows, layout.rows_len);
        free_boxed_slice(layout.cells, layout.cells_len);
    });
}

// --- Language, settings, keycap, UTF-8 utilities ---

#[no_mangle]
pub extern "C" fn sebtype_lang_id(lang: SebtypeLang) -> *const c_char {
    ffi_guard(c"en".as_ptr(), || match lang_from_c(lang) {
        Lang::English => {
            debug_assert_eq!(lang_id(Lang::English), "en");
            c"en".as_ptr()
        }
        Lang::Chinese => {
            debug_assert_eq!(lang_id(Lang::Chinese), "zh");
            c"zh".as_ptr()
        }
        Lang::Japanese => {
            debug_assert_eq!(lang_id(Lang::Japanese), "ja");
            c"ja".as_ptr()
        }
    })
}

#[no_mangle]
pub extern "C" fn sebtype_lang_name(lang: SebtypeLang) -> *const c_char {
    ffi_guard(c"English".as_ptr(), || match lang_from_c(lang) {
        Lang::English => {
            debug_assert_eq!(lang_name(Lang::English), "English");
            c"English".as_ptr()
        }
        Lang::Chinese => {
            debug_assert_eq!(lang_name(Lang::Chinese), "中文");
            c"中文".as_ptr()
        }
        Lang::Japanese => {
            debug_assert_eq!(lang_name(Lang::Japanese), "日本語");
            c"日本語".as_ptr()
        }
    })
}

#[no_mangle]
pub extern "C" fn sebtype_chinese_scheme_id(scheme: SebtypeChineseScheme) -> *const c_char {
    ffi_guard(c"pinyin".as_ptr(), || match scheme_from_c(scheme) {
        ChineseScheme::Pinyin => {
            debug_assert_eq!(chinese_scheme_id(ChineseScheme::Pinyin), "pinyin");
            c"pinyin".as_ptr()
        }
        ChineseScheme::Wubi86 => {
            debug_assert_eq!(chinese_scheme_id(ChineseScheme::Wubi86), "wubi86");
            c"wubi86".as_ptr()
        }
    })
}

#[no_mangle]
pub extern "C" fn sebtype_system_language() -> SebtypeLang {
    ffi_guard(SebtypeLang::English, || lang_to_c(system_language()))
}

#[no_mangle]
pub extern "C" fn sebtype_settings_default() -> SebtypeSettings {
    ffi_guard(settings_to_c(&Settings::default()), || {
        settings_to_c(&Settings::default())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_settings_parse(ini: *const c_char, len: usize) -> SebtypeSettings {
    ffi_guard(settings_to_c(&Settings::default()), || {
        let text = bytes_to_string(ini, len);
        settings_to_c(&Settings::parse(&text))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_settings_serialize(
    settings: *const SebtypeSettings,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        let s = if settings.is_null() {
            Settings::default()
        } else {
            settings_from_c(&*settings)
        };
        alloc_string(&s.serialize())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_keycap_base(icon: *const c_char, len: usize) -> u32 {
    ffi_guard(0x5b331c, || {
        let text = bytes_to_string(icon, len);
        keycap::base(&text)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_utf8_tail(
    text: *const c_char,
    len: usize,
    max_bytes: usize,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        let s = bytes_to_string(text, len);
        let tail = RecentContext::utf8_tail(&s, max_bytes);
        alloc_string(&tail)
    })
}

// --- Engine constructors & standalone ops ---

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_new_pinyin(
    cfg: *const SebtypePinyinConfig,
) -> *mut SebtypeEngine {
    ffi_guard(ptr::null_mut(), || {
        if cfg.is_null() {
            return ptr::null_mut();
        }
        let c = &*cfg;
        let paths = PinyinPaths {
            dict_file: cstr_to_string(c.dict_file),
            dict_offset: c.dict_offset,
            dict_length: c.dict_length,
            user_dir: cstr_to_string(c.user_dir),
            touch: c.touch,
        };
        let eng = make_pinyin(&paths);
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Generic(eng),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_with_chinese_model(
    base: *mut SebtypeEngine,
    cfg: *const SebtypeChineseModelConfig,
    ready_cb: SebtypeReadyFn,
    ready_userdata: *mut c_void,
    ready_drop: SebtypeDropFn,
) -> *mut SebtypeEngine {
    let guard = make_callback_box(ready_cb, ready_userdata, ready_drop);
    if base.is_null() {
        drop(guard);
        return ptr::null_mut();
    }
    if cfg.is_null() {
        drop(guard);
        return base;
    }
    ffi_guard(ptr::null_mut(), || {
        let base_box = Box::from_raw(base);
        let c = &*cfg;
        let paths = ChineseModelPaths {
            model: cstr_to_string(c.model),
            threads: c.threads.max(1) as usize,
            rank_delay: Duration::from_millis(c.rank_delay_ms as u64),
            synchronous: c.synchronous,
            beam: c.beam,
            readings: cstr_to_string(c.readings),
            next_words: c.next_words,
            field_text: c.field_text,
            polling: c.polling,
            score_count: c.score_count,
            max_gen_syllables: c.max_gen_syllables,
            dump_active: None,
            on_dump: None,
            dump_score_count: 0,
            model_offset: c.model_offset,
            model_length: c.model_length,
        };
        let ready: Option<Box<dyn Fn() + Send>> =
            guard.map(|g| Box::new(move || g.call()) as Box<dyn Fn() + Send>);
        let eng = with_chinese_model(base_box.inner.into_boxed_engine(), paths, ready);
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Generic(eng),
        }))
    })
}

struct WubiLmShared {
    ready: AtomicBool,
    model: Mutex<Option<ZhLm>>,
}

struct WubiLmHandle {
    shared: Arc<WubiLmShared>,
    loader: Option<thread::JoinHandle<()>>,
}

impl Drop for WubiLmHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.loader.take() {
            let _ = handle.join();
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_new_wubi(
    cfg: *const SebtypeWubiConfig,
    pinyin_fallback: *mut SebtypeEngine,
) -> *mut SebtypeEngine {
    ffi_guard(ptr::null_mut(), || {
        let fallback = if pinyin_fallback.is_null() {
            None
        } else {
            Some(Box::from_raw(pinyin_fallback).inner.into_boxed_engine())
        };
        if cfg.is_null() {
            return ptr::null_mut();
        }
        let c = &*cfg;
        let lm_path = cstr_to_string(c.lm_model_path);
        let lm_score = if !lm_path.is_empty() {
            let shared = Arc::new(WubiLmShared {
                ready: AtomicBool::new(false),
                model: Mutex::new(None),
            });
            let bg = Arc::clone(&shared);
            let threads = c.lm_threads.max(1) as usize;
            let polling = c.lm_polling;
            let offset = c.lm_model_offset;
            let length = c.lm_model_length;
            let loader = thread::Builder::new()
                .name("sebtype-wubi-lm".into())
                .spawn(move || {
                    match ZhLm::open(&lm_path, threads, polling, offset, length) {
                        Ok(model) => {
                            if let Ok(mut slot) = bg.model.lock() {
                                *slot = Some(model);
                            }
                        }
                        Err(e) => {
                            let _ = writeln!(std::io::stderr(), "sebtype-im: Wubi zh_lm load failed: {e}");
                        }
                    }
                    bg.ready.store(true, Ordering::Release);
                })
                .ok();
            if loader.is_none() {
                shared.ready.store(true, Ordering::Release);
            }
            let handle = WubiLmHandle { shared, loader };
            Some(Box::new(move |context: &str, texts: &[String]| -> Vec<f32> {
                if context.is_empty() || texts.len() < 2 {
                    return Vec::new();
                }
                if !handle.shared.ready.load(Ordering::Acquire) {
                    return Vec::new();
                }
                let Ok(mut guard) = handle.shared.model.lock() else {
                    return Vec::new();
                };
                let Some(model) = guard.as_mut() else {
                    return Vec::new();
                };
                match model.plain(context, texts) {
                    Ok(scores) => scores,
                    Err(e) => {
                        let _ = writeln!(std::io::stderr(), "sebtype-im: Wubi zh_lm score failed: {e}");
                        Vec::new()
                    }
                }
            }) as sebtype_wubi::LmScorer)
        } else {
            None
        };

        let paths = WubiPaths {
            dict_file: cstr_to_string(c.dict_file),
            dict_offset: c.dict_offset,
            dict_length: c.dict_length,
            user_dir: cstr_to_string(c.user_dir),
            pinyin_fallback: fallback,
            lm_score,
        };
        let eng = make_wubi(paths);
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Generic(eng),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_new_japanese(
    cfg: *const SebtypeJapaneseConfig,
) -> *mut SebtypeEngine {
    ffi_guard(ptr::null_mut(), || {
        if cfg.is_null() {
            return ptr::null_mut();
        }
        let c = &*cfg;
        let paths = JapanesePaths {
            dict_file: cstr_to_string(c.dict_file),
            dict_offset: c.dict_offset,
            dict_length: c.dict_length,
            user_dir: cstr_to_string(c.user_dir),
            legacy_mozc_dir: cstr_to_string(c.legacy_mozc_dir),
            touch: c.touch,
        };
        let eng = make_japanese(&paths);
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Japanese(eng),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_with_japanese_model(
    base: *mut SebtypeEngine,
    cfg: *const SebtypeJapaneseModelConfig,
    ready_cb: SebtypeReadyFn,
    ready_userdata: *mut c_void,
    ready_drop: SebtypeDropFn,
) -> *mut SebtypeEngine {
    let guard = make_callback_box(ready_cb, ready_userdata, ready_drop);
    if base.is_null() {
        drop(guard);
        return ptr::null_mut();
    }
    if cfg.is_null() {
        drop(guard);
        return base;
    }
    ffi_guard(ptr::null_mut(), || {
        let base_box = Box::from_raw(base);
        let c = &*cfg;
        let paths = JapaneseModelPaths {
            model: cstr_to_string(c.model),
            threads: c.threads.max(1),
            rank_delay: Duration::from_millis(c.rank_delay_ms as u64),
            synchronous: c.synchronous,
            require_model: c.require_model,
            next_words: c.next_words,
            field_text: c.field_text,
            polling: c.polling,
            beam: c.beam,
            score_count: c.score_count,
            model_offset: c.model_offset,
            model_length: c.model_length,
            ..JapaneseModelPaths::default()
        };
        let ready: Option<sebtype_japanese::ReadyCallback> = guard.map(|g| {
            let shared = Arc::new(g);
            Arc::new(move || shared.call()) as sebtype_japanese::ReadyCallback
        });
        let model_base = match base_box.inner {
            EngineInner::Japanese(ja) => JapaneseModelBase::Native(ja),
            EngineInner::Generic(e) => JapaneseModelBase::Engine(e),
        };
        let eng: Box<dyn Engine> = with_japanese_model(model_base, paths, ready);
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Generic(eng),
        }))
    })
}

#[no_mangle]
pub extern "C" fn sebtype_engine_new_stub() -> *mut SebtypeEngine {
    ffi_guard(ptr::null_mut(), || {
        Box::into_raw(Box::new(SebtypeEngine {
            inner: EngineInner::Generic(Box::new(StubEngine::default())),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_forget(engine: *mut SebtypeEngine) {
    ffi_guard((), || {
        if !engine.is_null() {
            (*engine).inner.as_engine_mut().forget();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_forget_error(engine: *const SebtypeEngine) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if engine.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*engine).inner.as_engine().forget_error())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_engine_free(engine: *mut SebtypeEngine) {
    ffi_guard((), || {
        if !engine.is_null() {
            drop(Box::from_raw(engine));
        }
    });
}

// --- Core lifecycle & methods ---

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_new(
    factory: SebtypeEngineFactoryFn,
    factory_userdata: *mut c_void,
    factory_drop: SebtypeDropFn,
    settings: *const SebtypeSettings,
) -> *mut SebtypeCore {
    ffi_guard(ptr::null_mut(), || {
        let initial = if settings.is_null() {
            Settings::default()
        } else {
            settings_from_c(&*settings)
        };
        let factory_box: sebtype_core::EngineFactory = if let Some(f) = factory {
            let guard = FactoryGuard {
                factory: f,
                userdata: factory_userdata,
                drop_fn: factory_drop,
            };
            Box::new(move |lang: Lang| guard.invoke(lang))
        } else {
            if let Some(d) = factory_drop {
                let _ = catch_unwind(AssertUnwindSafe(|| d(factory_userdata)));
            }
            Box::new(|_lang: Lang| None)
        };
        let core = Core::with_default_clock(factory_box, initial);
        Box::into_raw(Box::new(SebtypeCore {
            core,
            pending_chore: Arc::new(Mutex::new(None)),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_free(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            drop(Box::from_raw(core));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_key(core: *mut SebtypeCore, key: SebtypeKey) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.key(&key_from_c(key))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_language(core: *const SebtypeCore) -> SebtypeLang {
    ffi_guard(SebtypeLang::English, || {
        if core.is_null() {
            return SebtypeLang::English;
        }
        lang_to_c((*core).core.language())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_select_language(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.select_language(lang_from_c(lang));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_toggle_language(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.toggle_language();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_focus_app(
    core: *mut SebtypeCore,
    app: *const c_char,
    app_len: usize,
    preserve_shift: bool,
) {
    ffi_guard((), || {
        if !core.is_null() {
            let s = bytes_to_string(app, app_len);
            (*core).core.focus_app(&s, preserve_shift);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_rebind_app(
    core: *mut SebtypeCore,
    app: *const c_char,
    app_len: usize,
) {
    ffi_guard((), || {
        if !core.is_null() {
            let s = bytes_to_string(app, app_len);
            (*core).core.rebind_app(&s);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_forget_app(
    core: *mut SebtypeCore,
    app: *const c_char,
    app_len: usize,
) {
    ffi_guard((), || {
        if !core.is_null() {
            let s = bytes_to_string(app, app_len);
            (*core).core.forget_app(&s);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_scope(
    core: *mut SebtypeCore,
    scope: *const c_char,
    scope_len: usize,
    named: bool,
) {
    ffi_guard((), || {
        if !core.is_null() {
            let s = bytes_to_string(scope, scope_len);
            (*core).core.set_scope(&s, named);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_active_scope(core: *const SebtypeCore) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.active_scope())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_clear_recent_context(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.clear_recent_context();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_forget(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.forget();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_forget_lang(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.forget_lang(lang_from_c(lang));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_end_latin(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.end_latin(lang_from_c(lang));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_cancel_shift(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.cancel_shift();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_caps_lock(core: *mut SebtypeCore, on: bool) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.set_caps_lock(on);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_caps_lock(core: *const SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.caps_lock()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_settings(core: *const SebtypeCore) -> SebtypeSettings {
    ffi_guard(settings_to_c(&Settings::default()), || {
        if core.is_null() {
            return settings_to_c(&Settings::default());
        }
        settings_to_c((*core).core.settings())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_settings(
    core: *mut SebtypeCore,
    settings: *const SebtypeSettings,
) {
    ffi_guard((), || {
        if !core.is_null() && !settings.is_null() {
            (*core).core.set_settings(settings_from_c(&*settings));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_take_commit(core: *mut SebtypeCore) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.take_commit())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_preedit(core: *mut SebtypeCore) -> SebtypePreedit {
    ffi_guard(SebtypePreedit::default(), || {
        if core.is_null() {
            return SebtypePreedit::default();
        }
        preedit_to_c((*core).core.preedit())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_page(core: *mut SebtypeCore) -> SebtypePage {
    ffi_guard(SebtypePage::default(), || {
        if core.is_null() {
            return SebtypePage::default();
        }
        page_to_c((*core).core.page())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_aux(core: *mut SebtypeCore) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.aux())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_select(core: *mut SebtypeCore, index_on_page: i32) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.select(index_on_page);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_change_page(core: *mut SebtypeCore, next: bool) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.change_page(next);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_focus_out(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.focus_out();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_clear(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.clear();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_unfinished(core: *mut SebtypeCore) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.unfinished())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_flush(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.flush();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_flush_input(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.flush_input();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_candidates(
    core: *mut SebtypeCore,
    max_count: i32,
) -> SebtypeCandidateList {
    ffi_guard(SebtypeCandidateList::default(), || {
        if core.is_null() {
            return SebtypeCandidateList::default();
        }
        candidate_list_to_c((*core).core.candidates(max_count))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_candidate_window(
    core: *mut SebtypeCore,
    offset: i32,
    max_count: i32,
    out_has_more: *mut bool,
) -> SebtypeCandidateList {
    ffi_guard(SebtypeCandidateList::default(), || {
        if !out_has_more.is_null() {
            *out_has_more = false;
        }
        if core.is_null() {
            return SebtypeCandidateList::default();
        }
        let (items, more) = (*core).core.candidate_window(offset, max_count);
        if !out_has_more.is_null() {
            *out_has_more = more;
        }
        candidate_list_to_c(items)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_page_size(core: *mut SebtypeCore) -> i32 {
    ffi_guard(6, || {
        if core.is_null() {
            return 6;
        }
        (*core).core.page_size()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_highlighted(core: *mut SebtypeCore) -> i32 {
    ffi_guard(-1, || {
        if core.is_null() {
            return -1;
        }
        (*core).core.highlighted()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_settle(core: *mut SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.settle()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_select_candidate(core: *mut SebtypeCore, index: i32) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.select_candidate(index);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_select_expanded_candidate(
    core: *mut SebtypeCore,
    index: i32,
) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.select_expanded_candidate(index);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_highlight_candidate(core: *mut SebtypeCore, index: i32) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.highlight_candidate(index);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_field(
    core: *mut SebtypeCore,
    field: SebtypeField,
    learning: bool,
) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.set_field(field_from_c(field), learning);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_field(core: *const SebtypeCore) -> SebtypeField {
    ffi_guard(SebtypeField::Text, || {
        if core.is_null() {
            return SebtypeField::Text;
        }
        field_to_c((*core).core.field())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_field_learning(core: *const SebtypeCore) -> bool {
    ffi_guard(true, || {
        if core.is_null() {
            return true;
        }
        (*core).core.field_learning()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_take_edit(core: *mut SebtypeCore) -> SebtypeEdit {
    ffi_guard(SebtypeEdit::default(), || {
        if core.is_null() {
            return SebtypeEdit::default();
        }
        edit_to_c((*core).core.take_edit())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_move_cursor(core: *mut SebtypeCore, chars: i32) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.move_cursor(chars);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_keys(
    core: *mut SebtypeCore,
    keys: SebtypeKeys,
    landscape: bool,
) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.set_keys(keys_from_c(keys), landscape);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_context(
    core: *mut SebtypeCore,
    before: *const c_char,
    before_len: usize,
    after: *const c_char,
    after_len: usize,
    selection: bool,
) {
    ffi_guard((), || {
        if !core.is_null() {
            let b = bytes_to_string(before, before_len);
            let a = bytes_to_string(after, after_len);
            (*core).core.set_context(&b, &a, selection);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_undo(core: *mut SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.undo()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_stop(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.stop(lang_from_c(lang));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_trim(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.trim();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_when_idle(
    core: *mut SebtypeCore,
    chore: SebtypeChore,
    cb: SebtypeChoreFn,
    userdata: *mut c_void,
    drop_fn: SebtypeDropFn,
) {
    let guard = make_callback_box(cb, userdata, drop_fn);
    if core.is_null() {
        drop(guard);
        return;
    }
    ffi_guard((), || {
        let Some(callback_box) = guard else {
            return;
        };
        let slot = Arc::clone(&(*core).pending_chore);
        (*core).core.when_idle(chore_from_c(chore), move |_c| {
            if let Ok(mut s) = slot.lock() {
                *s = Some(callback_box);
            }
        });
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_run_chores(core: *mut SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        let more = (*core).core.run_chores();
        let pending = (*core)
            .pending_chore
            .lock()
            .ok()
            .and_then(|mut s| s.take());
        if let Some(cb) = pending {
            // Borrow of `(*core).core` has ended; callback may safely re-enter sebtype_core_*
            // (except sebtype_core_free). Re-check chores_wait() afterwards in case `cb` queued
            // another chore.
            cb.call();
            drop(cb);
            return (*core).core.chores_wait();
        }
        more
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_chores_wait(core: *const SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.chores_wait()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_latin(core: *mut SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.latin()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_alternate(core: *mut SebtypeCore) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.alternate()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_alternate(core: *mut SebtypeCore, on: bool) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.set_alternate(on);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_icon(core: *mut SebtypeCore) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.icon())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_icon_for(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.icon_for(lang_from_c(lang)))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_readiness(core: *mut SebtypeCore) -> SebtypeReadiness {
    ffi_guard(SebtypeReadiness::Ready, || {
        if core.is_null() {
            return SebtypeReadiness::Ready;
        }
        readiness_to_c((*core).core.readiness())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_menu(core: *mut SebtypeCore) -> SebtypeMenu {
    ffi_guard(SebtypeMenu::default(), || {
        if core.is_null() {
            return SebtypeMenu::default();
        }
        menu_to_c((*core).core.menu())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_activate(
    core: *mut SebtypeCore,
    kind: SebtypeMenuItemKind,
    lang: SebtypeLang,
) {
    ffi_guard((), || {
        if core.is_null() {
            return;
        }
        let item = match kind {
            SebtypeMenuItemKind::Language => MenuItem::language(lang_from_c(lang), "", "", false),
            SebtypeMenuItemKind::Switch => MenuItem::switch(""),
            SebtypeMenuItemKind::Separator => MenuItem::separator(),
        };
        (*core).core.activate(&item);
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_take_notice(
    core: *mut SebtypeCore,
    compact: bool,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        alloc_string(&(*core).core.take_notice(compact))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_announce(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.announce();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_set_ui_language(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.set_ui_language(lang_from_c(lang));
        }
    });
}

// --- Engine inspection & maintenance on Core ---

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_has_running_engine(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.running(lang_from_c(lang)).is_some()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_ensure_engine(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core).core.engine(lang_from_c(lang)).is_some()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_composing(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_some_and(|e| e.composing())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_preedit(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypePreedit {
    ffi_guard(SebtypePreedit::default(), || {
        if core.is_null() {
            return SebtypePreedit::default();
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .map(|e| preedit_to_c(e.preedit()))
            .unwrap_or_default()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_page(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypePage {
    ffi_guard(SebtypePage::default(), || {
        if core.is_null() {
            return SebtypePage::default();
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .map(|e| page_to_c(e.page()))
            .unwrap_or_default()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_aux(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .map(|e| alloc_string(&e.aux()))
            .unwrap_or_default()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_unfinished(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .map(|e| alloc_string(&e.unfinished()))
            .unwrap_or_default()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_list_coming(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_some_and(|e| e.list_coming())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_busy(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_some_and(|e| e.busy())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_available(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(true, || {
        if core.is_null() {
            return true;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_none_or(|e| e.available())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_latin(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_some_and(|e| e.latin())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_alternate(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> bool {
    ffi_guard(false, || {
        if core.is_null() {
            return false;
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .is_some_and(|e| e.alternate())
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_save(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            if let Some(e) = (*core).core.running(lang_from_c(lang)) {
                e.save();
            }
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_deploy(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            if let Some(e) = (*core).core.running(lang_from_c(lang)) {
                e.deploy();
            }
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_forget(core: *mut SebtypeCore, lang: SebtypeLang) {
    ffi_guard((), || {
        if !core.is_null() {
            if let Some(e) = (*core).core.running(lang_from_c(lang)) {
                e.forget();
            }
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_engine_forget_error(
    core: *mut SebtypeCore,
    lang: SebtypeLang,
) -> SebtypeString {
    ffi_guard(SebtypeString::default(), || {
        if core.is_null() {
            return SebtypeString::default();
        }
        (*core)
            .core
            .running(lang_from_c(lang))
            .map(|e| alloc_string(&e.forget_error()))
            .unwrap_or_default()
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_save_all(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.for_each_engine(|e| e.save());
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_core_deploy_all(core: *mut SebtypeCore) {
    ffi_guard((), || {
        if !core.is_null() {
            (*core).core.for_each_engine(|e| e.deploy());
        }
    });
}

// --- Expanded multi-row candidate grid ---

#[no_mangle]
pub unsafe extern "C" fn sebtype_pack_expanded_grid(
    item_widths: *const f32,
    count: usize,
    content_width: f32,
    digit_slot: f32,
    em_width: f32,
    col_gap: f32,
    max_rows: i32,
    forced_cols: i32,
) -> SebtypeExpandedGridLayout {
    ffi_guard(SebtypeExpandedGridLayout::default(), || {
        let widths = if item_widths.is_null() || count == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(item_widths, count)
        };
        let layout = pack_expanded_grid(
            widths,
            content_width,
            digit_slot,
            em_width,
            col_gap,
            max_rows,
            forced_cols,
        );
        let cols_len = layout.col_left.len().min(layout.col_right.len());
        let (col_left, _) = alloc_boxed_slice(layout.col_left[..cols_len].to_vec());
        let (col_right, _) = alloc_boxed_slice(layout.col_right[..cols_len].to_vec());
        let rows_vec: Vec<SebtypeExpandedRow> = layout
            .rows
            .into_iter()
            .map(|r| SebtypeExpandedRow {
                start: r.start,
                end: r.end,
            })
            .collect();
        let (rows, rows_len) = alloc_boxed_slice(rows_vec);
        let cells_vec: Vec<SebtypeExpandedGridCell> = layout
            .cells
            .into_iter()
            .map(|c| SebtypeExpandedGridCell {
                row: c.row,
                col: c.col,
                span: c.span,
                left: c.left,
                right: c.right,
            })
            .collect();
        let (cells, cells_len) = alloc_boxed_slice(cells_vec);
        SebtypeExpandedGridLayout {
            cols: layout.cols,
            col_left,
            col_right,
            cols_len,
            rows,
            rows_len,
            cells,
            cells_len,
        }
    })
}

#[no_mangle]
pub extern "C" fn sebtype_expanded_grid_new() -> *mut SebtypeExpandedGrid {
    ffi_guard(ptr::null_mut(), || {
        Box::into_raw(Box::new(SebtypeExpandedGrid {
            state: ExpandedGridState::new(),
        }))
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_free(grid: *mut SebtypeExpandedGrid) {
    ffi_guard((), || {
        if !grid.is_null() {
            drop(Box::from_raw(grid));
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_active(grid: *const SebtypeExpandedGrid) -> bool {
    ffi_guard(false, || !grid.is_null() && (*grid).state.active())
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_has_swallowed(
    grid: *const SebtypeExpandedGrid,
) -> bool {
    ffi_guard(false, || !grid.is_null() && (*grid).state.has_swallowed())
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_page_start(grid: *const SebtypeExpandedGrid) -> i32 {
    ffi_guard(0, || if grid.is_null() { 0 } else { (*grid).state.page_start() })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_fetch_count(
    grid: *const SebtypeExpandedGrid,
) -> i32 {
    ffi_guard(sebtype_core::EXPANDED_FETCH_COUNT, || {
        if grid.is_null() {
            sebtype_core::EXPANDED_FETCH_COUNT
        } else {
            (*grid).state.fetch_count()
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_cursor(grid: *const SebtypeExpandedGrid) -> i32 {
    ffi_guard(0, || if grid.is_null() { 0 } else { (*grid).state.cursor() })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_global_cursor(
    grid: *const SebtypeExpandedGrid,
) -> i32 {
    ffi_guard(0, || {
        if grid.is_null() {
            0
        } else {
            (*grid).state.global_cursor()
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_locked_width(
    grid: *const SebtypeExpandedGrid,
) -> f32 {
    ffi_guard(0.0, || {
        if grid.is_null() {
            0.0
        } else {
            (*grid).state.locked_width()
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_forced_cols(
    grid: *const SebtypeExpandedGrid,
) -> i32 {
    ffi_guard(0, || {
        if grid.is_null() {
            0
        } else {
            (*grid).state.forced_cols()
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_placement(
    grid: *const SebtypeExpandedGrid,
) -> SebtypeExpandedPlacement {
    ffi_guard(SebtypeExpandedPlacement::Keep, || {
        if grid.is_null() {
            return SebtypeExpandedPlacement::Keep;
        }
        match (*grid).state.placement() {
            ExpandedPlacement::Keep => SebtypeExpandedPlacement::Keep,
            ExpandedPlacement::First => SebtypeExpandedPlacement::First,
            ExpandedPlacement::Last => SebtypeExpandedPlacement::Last,
            ExpandedPlacement::TopRowNearestX => SebtypeExpandedPlacement::TopRowNearestX,
            ExpandedPlacement::BottomRowNearestX => SebtypeExpandedPlacement::BottomRowNearestX,
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_has_prev(grid: *const SebtypeExpandedGrid) -> bool {
    ffi_guard(false, || !grid.is_null() && (*grid).state.has_prev())
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_has_next(
    grid: *const SebtypeExpandedGrid,
    visible_count: i32,
) -> bool {
    ffi_guard(false, || {
        !grid.is_null() && (*grid).state.has_next(visible_count)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_enter(
    grid: *mut SebtypeExpandedGrid,
    collapsed_page_start: i32,
    collapsed_highlighted: i32,
    collapsed_width: f32,
) {
    ffi_guard((), || {
        if !grid.is_null() {
            (*grid)
                .state
                .enter(collapsed_page_start, collapsed_highlighted, collapsed_width);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_collapse(
    grid: *mut SebtypeExpandedGrid,
    keep_swallow: bool,
) {
    ffi_guard((), || {
        if !grid.is_null() {
            (*grid).state.collapse(keep_swallow);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_clear_swallowed(grid: *mut SebtypeExpandedGrid) {
    ffi_guard((), || {
        if !grid.is_null() {
            (*grid).state.clear_swallowed();
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_set_locked_width(
    grid: *mut SebtypeExpandedGrid,
    width: f32,
) {
    ffi_guard((), || {
        if !grid.is_null() {
            (*grid).state.set_locked_width(width);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_set_fetch_result(
    grid: *mut SebtypeExpandedGrid,
    fetched_count: i32,
    has_more_after_fetch: bool,
) {
    ffi_guard((), || {
        if !grid.is_null() {
            (*grid)
                .state
                .set_fetch_result(fetched_count, has_more_after_fetch);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_apply_metrics(
    grid: *mut SebtypeExpandedGrid,
    metrics: *const SebtypeExpandedGridMetricsView,
) -> i32 {
    ffi_guard(-1, || {
        if grid.is_null() {
            return -1;
        }
        let m = metrics_from_view(metrics);
        (*grid).state.apply_metrics(&m)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_needs_backward_align(
    grid: *const SebtypeExpandedGrid,
    visible_count: i32,
) -> bool {
    ffi_guard(false, || {
        !grid.is_null() && (*grid).state.needs_backward_align(visible_count)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_align_backward_trim(
    grid: *mut SebtypeExpandedGrid,
    visible_count: i32,
) -> i32 {
    ffi_guard(0, || {
        if grid.is_null() {
            0
        } else {
            (*grid).state.align_backward_trim(visible_count)
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_page_next(
    grid: *mut SebtypeExpandedGrid,
    visible_count: i32,
    current_cols: i32,
) -> bool {
    ffi_guard(false, || {
        !grid.is_null() && (*grid).state.page_next(visible_count, current_cols)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_page_prev(
    grid: *mut SebtypeExpandedGrid,
    visible_count: i32,
    fallback_step: i32,
) -> bool {
    ffi_guard(false, || {
        !grid.is_null() && (*grid).state.page_prev(visible_count, fallback_step)
    })
}

#[no_mangle]
pub unsafe extern "C" fn sebtype_expanded_grid_handle_key(
    grid: *mut SebtypeExpandedGrid,
    key: SebtypeKey,
    metrics: *const SebtypeExpandedGridMetricsView,
    fallback_step: i32,
) -> SebtypeExpandedKeyResult {
    ffi_guard(SebtypeExpandedKeyResult::default(), || {
        if grid.is_null() {
            return SebtypeExpandedKeyResult::default();
        }
        let m = metrics_from_view(metrics);
        let res = (*grid).state.handle_key(&key_from_c(key), &m, fallback_step);
        SebtypeExpandedKeyResult {
            kind: match res.kind {
                ExpandedKeyKind::PassThrough => SebtypeExpandedKeyKind::PassThrough,
                ExpandedKeyKind::Swallow => SebtypeExpandedKeyKind::Swallow,
                ExpandedKeyKind::Redraw => SebtypeExpandedKeyKind::Redraw,
                ExpandedKeyKind::FetchPage => SebtypeExpandedKeyKind::FetchPage,
                ExpandedKeyKind::SelectGlobal => SebtypeExpandedKeyKind::SelectGlobal,
                ExpandedKeyKind::Collapse => SebtypeExpandedKeyKind::Collapse,
            },
            global_index: res.global_index,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    unsafe fn take_str(s: SebtypeString) -> String {
        let out = if s.data.is_null() || s.len == 0 {
            String::new()
        } else {
            let bytes = std::slice::from_raw_parts(s.data as *const u8, s.len);
            assert_eq!(*s.data.add(s.len), 0, "SebtypeString must be NUL-terminated");
            std::str::from_utf8(bytes).unwrap().to_owned()
        };
        sebtype_string_free(s);
        out
    }

    #[test]
    fn null_safety_and_basic_utilities() {
        unsafe {
            assert_eq!(CStr::from_ptr(sebtype_lang_id(SebtypeLang::Chinese)).to_str().unwrap(), "zh");
            assert_eq!(CStr::from_ptr(sebtype_lang_name(SebtypeLang::Japanese)).to_str().unwrap(), "日本語");
            assert_eq!(
                CStr::from_ptr(sebtype_chinese_scheme_id(SebtypeChineseScheme::Wubi86))
                    .to_str()
                    .unwrap(),
                "wubi86"
            );
            assert_eq!(sebtype_keycap_base(c"en".as_ptr(), 2), 0x8464d2);
            assert_eq!(sebtype_keycap_base(c"zh".as_ptr(), 2), 0xda5f7e);
            assert_eq!(sebtype_keycap_base(ptr::null(), 0), 0x5b331c);

            let text = "你好世界";
            let tail = take_str(sebtype_utf8_tail(text.as_ptr() as *const c_char, text.len(), 6));
            assert_eq!(tail, "世界");

            // NULL pointers never crash or panic.
            sebtype_core_free(ptr::null_mut());
            sebtype_engine_free(ptr::null_mut());
            sebtype_expanded_grid_free(ptr::null_mut());
            assert!(!sebtype_core_key(
                ptr::null_mut(),
                SebtypeKey { sym: b'a' as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
            ));
            assert_eq!(sebtype_core_language(ptr::null()), SebtypeLang::English);
            assert!(!sebtype_core_has_running_engine(ptr::null_mut(), SebtypeLang::Chinese));
            assert!(sebtype_core_engine_available(ptr::null_mut(), SebtypeLang::Chinese));
        }
    }

    #[test]
    fn settings_parse_and_serialize_roundtrip() {
        unsafe {
            let ini = "[Languages]\nOrder=zh,en,ja\n[Chinese]\nTraditional=true\nScheme=wubi86\nFuzzy=z_zh,an_ang\n[Candidates]\nPinyinRow=0\nPageSize=8\n[Learning]\nOn=false\n";
            let s = sebtype_settings_parse(ini.as_ptr() as *const c_char, ini.len());
            assert_eq!(s.languages_len, 3);
            assert_eq!(s.languages[0], SebtypeLang::Chinese);
            assert_eq!(s.traditional, 1);
            assert_eq!(s.chinese_scheme, SebtypeChineseScheme::Wubi86);
            assert_eq!(s.fuzzy_pinyin, sebtype_core::fuzzy::Z_ZH | sebtype_core::fuzzy::AN_ANG);
            assert!(!s.pinyin_row);
            assert_eq!(s.page_size, 8);
            assert!(!s.learning);

            let serialized = take_str(sebtype_settings_serialize(&s));
            assert!(serialized.contains("Order=zh,en,ja"));
            assert!(serialized.contains("Scheme=wubi86"));
            assert!(serialized.contains("PinyinRow=0"));
        }
    }

    #[test]
    fn core_stub_menu_switching_and_factory_drop() {
        static DROPPED: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn factory(lang: SebtypeLang, _ud: *mut c_void) -> *mut SebtypeEngine {
            if lang == SebtypeLang::English {
                ptr::null_mut()
            } else {
                sebtype_engine_new_stub()
            }
        }
        unsafe extern "C" fn drop_ud(_ud: *mut c_void) {
            DROPPED.fetch_add(1, Ordering::SeqCst);
        }

        unsafe {
            let settings = sebtype_settings_default();
            let core = sebtype_core_new(Some(factory), ptr::null_mut(), Some(drop_ud), &settings);
            assert!(!core.is_null());
            assert_eq!(sebtype_core_language(core), SebtypeLang::English);
            assert_eq!(take_str(sebtype_core_icon(core)), "en");

            sebtype_core_select_language(core, SebtypeLang::Chinese);
            assert_eq!(sebtype_core_language(core), SebtypeLang::Chinese);
            assert_eq!(take_str(sebtype_core_icon(core)), "zh");
            assert!(sebtype_core_has_running_engine(core, SebtypeLang::Chinese));

            let menu = sebtype_core_menu(core);
            assert_eq!(menu.len, 6);
            sebtype_menu_free(menu);

            sebtype_core_set_alternate(core, true);
            assert!(sebtype_core_alternate(core));

            sebtype_core_free(core);
            assert_eq!(DROPPED.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn expanded_grid_pack_and_navigation() {
        unsafe {
            let widths = [30.0f32; 20];
            let layout = sebtype_pack_expanded_grid(widths.as_ptr(), widths.len(), 320.0, 20.0, 14.0, 10.0, 5, 0);
            assert!(layout.cols >= 2);
            assert!(layout.rows_len >= 1);
            assert!(layout.cells_len > 0);
            sebtype_expanded_grid_layout_free(layout);

            let grid = sebtype_expanded_grid_new();
            assert!(!sebtype_expanded_grid_active(grid));
            sebtype_expanded_grid_enter(grid, 0, 1, 320.0);
            assert!(sebtype_expanded_grid_active(grid));
            assert_eq!(sebtype_expanded_grid_cursor(grid), 1);

            let rows = [
                SebtypeExpandedRow { start: 0, end: 3 },
                SebtypeExpandedRow { start: 3, end: 6 },
            ];
            let centers = [20.0f32, 60.0, 100.0, 20.0, 60.0, 100.0];
            let metrics = SebtypeExpandedGridMetricsView {
                visible_count: 6,
                grid_cols: 3,
                rows: rows.as_ptr(),
                rows_len: rows.len(),
                cell_center_x: centers.as_ptr(),
                cell_center_x_len: centers.len(),
            };
            sebtype_expanded_grid_set_fetch_result(grid, 6, false);
            assert_eq!(sebtype_expanded_grid_apply_metrics(grid, &metrics), 1);

            let down = SebtypeKey {
                sym: 0xff54,
                mods: 0,
                release: false,
                x: -1,
                y: -1,
                repeat: false,
            };
            let res = sebtype_expanded_grid_handle_key(grid, down, &metrics, 6);
            assert_eq!(res.kind, SebtypeExpandedKeyKind::Redraw);
            assert_eq!(sebtype_expanded_grid_cursor(grid), 4);

            sebtype_expanded_grid_free(grid);
        }
    }

    #[test]
    fn real_pinyin_wubi_japanese_through_capi() {
        let root = repo_root();
        let zh_dict = root.join("data/chinese/zh.dict");
        let wb_dict = root.join("data/wubi/wb86.dict");
        let ja_dict = root.join("data/japanese/ja.dict");
        assert!(zh_dict.exists(), "missing repo dictionary: {}", zh_dict.display());
        assert!(wb_dict.exists(), "missing repo dictionary: {}", wb_dict.display());
        assert!(ja_dict.exists(), "missing repo dictionary: {}", ja_dict.display());

        let tmp = std::env::temp_dir().join(format!("sebtype-capi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        struct PathsCtx {
            zh_dict: CString,
            wb_dict: CString,
            ja_dict: CString,
            user_dir: CString,
            wubi: bool,
        }

        unsafe extern "C" fn make_engine(lang: SebtypeLang, ud: *mut c_void) -> *mut SebtypeEngine {
            let ctx = &*(ud as *const PathsCtx);
            match lang {
                SebtypeLang::English => ptr::null_mut(),
                SebtypeLang::Chinese => {
                    let py_cfg = SebtypePinyinConfig {
                        dict_file: ctx.zh_dict.as_ptr(),
                        dict_offset: 0,
                        dict_length: 0,
                        user_dir: ctx.user_dir.as_ptr(),
                        touch: false,
                    };
                    let py = sebtype_engine_new_pinyin(&py_cfg);
                    if ctx.wubi {
                        let wb_cfg = SebtypeWubiConfig {
                            dict_file: ctx.wb_dict.as_ptr(),
                            dict_offset: 0,
                            dict_length: 0,
                            user_dir: ctx.user_dir.as_ptr(),
                            lm_model_path: ptr::null(),
                            lm_threads: 1,
                            lm_polling: false,
                            lm_model_offset: 0,
                            lm_model_length: 0,
                        };
                        sebtype_engine_new_wubi(&wb_cfg, py)
                    } else {
                        py
                    }
                }
                SebtypeLang::Japanese => {
                    let ja_cfg = SebtypeJapaneseConfig {
                        dict_file: ctx.ja_dict.as_ptr(),
                        dict_offset: 0,
                        dict_length: 0,
                        user_dir: ctx.user_dir.as_ptr(),
                        legacy_mozc_dir: ptr::null(),
                        touch: false,
                    };
                    sebtype_engine_new_japanese(&ja_cfg)
                }
            }
        }

        unsafe {
            let mut ctx = PathsCtx {
                zh_dict: CString::new(zh_dict.to_str().unwrap()).unwrap(),
                wb_dict: CString::new(wb_dict.to_str().unwrap()).unwrap(),
                ja_dict: CString::new(ja_dict.to_str().unwrap()).unwrap(),
                user_dir: CString::new(tmp.to_str().unwrap()).unwrap(),
                wubi: false,
            };
            let settings = sebtype_settings_default();
            let core = sebtype_core_new(
                Some(make_engine),
                &mut ctx as *mut PathsCtx as *mut c_void,
                None,
                &settings,
            );
            assert!(!core.is_null());

            // 1. Pinyin: "nihao" + Space -> "你好"
            sebtype_core_select_language(core, SebtypeLang::Chinese);
            for b in b"nihao" {
                assert!(sebtype_core_key(
                    core,
                    SebtypeKey { sym: *b as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
                ));
            }
            assert!(sebtype_core_engine_composing(core, SebtypeLang::Chinese));
            let page = sebtype_core_page(core);
            assert!(page.items_len > 0);
            sebtype_page_free(page);
            assert!(sebtype_core_key(
                core,
                SebtypeKey { sym: 0x20, mods: 0, release: false, x: -1, y: -1, repeat: false }
            ));
            assert_eq!(take_str(sebtype_core_take_commit(core)), "你好");

            // 2. Japanese: "nihon" + Space -> candidate page includes 日本
            sebtype_core_select_language(core, SebtypeLang::Japanese);
            for b in b"nihon" {
                assert!(sebtype_core_key(
                    core,
                    SebtypeKey { sym: *b as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
                ));
            }
            assert!(sebtype_core_engine_composing(core, SebtypeLang::Japanese));
            assert!(sebtype_core_key(
                core,
                SebtypeKey { sym: 0x20, mods: 0, release: false, x: -1, y: -1, repeat: false }
            ));
            let mut has_more = false;
            let cands = sebtype_core_candidate_window(core, 0, 10, &mut has_more);
            assert!(cands.len > 0);
            sebtype_candidate_list_free(cands);
            sebtype_core_clear(core);

            // 3. Wubi 86 with Pinyin Z-key assist
            sebtype_core_stop(core, SebtypeLang::Chinese);
            ctx.wubi = true;
            sebtype_core_select_language(core, SebtypeLang::Chinese);
            for b in b"znihao" {
                assert!(sebtype_core_key(
                    core,
                    SebtypeKey { sym: *b as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
                ));
            }
            let wpage = sebtype_core_page(core);
            assert!(wpage.items_len > 0);
            sebtype_page_free(wpage);

            sebtype_core_free(core);
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn focus_rebind_scope_and_chores_drop_lifecycle() {
        static CHORE_DROPS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn chore_cb(_ud: *mut c_void) {}
        unsafe extern "C" fn chore_drop(_ud: *mut c_void) {
            CHORE_DROPS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn factory(lang: SebtypeLang, _ud: *mut c_void) -> *mut SebtypeEngine {
            if lang == SebtypeLang::English {
                ptr::null_mut()
            } else {
                sebtype_engine_new_stub()
            }
        }

        unsafe {
            let settings = sebtype_settings_default();
            let core = sebtype_core_new(Some(factory), ptr::null_mut(), None, &settings);

            let app_a = "org.kde.kate";
            let app_b = "org.mozilla.firefox";
            sebtype_core_focus_app(core, app_a.as_ptr() as *const c_char, app_a.len(), false);
            sebtype_core_select_language(core, SebtypeLang::Chinese);
            sebtype_core_set_scope(core, app_a.as_ptr() as *const c_char, app_a.len(), true);
            assert_eq!(take_str(sebtype_core_active_scope(core)), app_a);

            // Switching to app_b restores home language and clears scope until re-opted in.
            sebtype_core_focus_app(core, app_b.as_ptr() as *const c_char, app_b.len(), false);
            assert_eq!(sebtype_core_language(core), SebtypeLang::English);
            assert!(take_str(sebtype_core_active_scope(core)).is_empty());

            // Returning to app_a restores Chinese.
            sebtype_core_focus_app(core, app_a.as_ptr() as *const c_char, app_a.len(), false);
            assert_eq!(sebtype_core_language(core), SebtypeLang::Chinese);

            // Rebinding keeps Chinese and clears scope.
            let app_c = "com.example.late";
            sebtype_core_rebind_app(core, app_c.as_ptr() as *const c_char, app_c.len());
            assert_eq!(sebtype_core_language(core), SebtypeLang::Chinese);
            assert!(take_str(sebtype_core_active_scope(core)).is_empty());

            // Scheduling a chore twice replaces the first (dropping its userdata) and destroying
            // Core drops the remaining chore userdata cleanly.
            sebtype_core_when_idle(
                core,
                SebtypeChore::Save,
                Some(chore_cb),
                ptr::null_mut(),
                Some(chore_drop),
            );
            assert!(sebtype_core_chores_wait(core));
            sebtype_core_when_idle(
                core,
                SebtypeChore::Save,
                Some(chore_cb),
                ptr::null_mut(),
                Some(chore_drop),
            );
            assert_eq!(CHORE_DROPS.load(Ordering::SeqCst), 1);

            sebtype_core_free(core);
            assert_eq!(CHORE_DROPS.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn async_chinese_and_japanese_models_fire_ready_and_shutdown_cleanly() {
        let root = repo_root();
        let zh_dict = root.join("data/chinese/zh.dict");
        let zh_model = root.join("engines/sebtype-lm/chinese.sblm");
        let ja_dict = root.join("data/japanese/ja.dict");
        let ja_model = root.join("engines/sebtype-lm/japanese.sblm");
        assert!(zh_dict.exists(), "missing repo dictionary: {}", zh_dict.display());
        assert!(zh_model.exists(), "missing repo model: {}", zh_model.display());
        assert!(ja_dict.exists(), "missing repo dictionary: {}", ja_dict.display());
        assert!(ja_model.exists(), "missing repo model: {}", ja_model.display());

        let tmp = std::env::temp_dir().join(format!("sebtype-capi-lm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        struct ReadyCounter {
            hits: AtomicUsize,
            dropped: AtomicBool,
        }
        unsafe extern "C" fn on_ready(ud: *mut c_void) {
            let c = &*(ud as *const ReadyCounter);
            c.hits.fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn on_drop(ud: *mut c_void) {
            let c = &*(ud as *const ReadyCounter);
            c.dropped.store(true, Ordering::SeqCst);
        }

        let zh_counter = Box::new(ReadyCounter {
            hits: AtomicUsize::new(0),
            dropped: AtomicBool::new(false),
        });
        let ja_counter = Box::new(ReadyCounter {
            hits: AtomicUsize::new(0),
            dropped: AtomicBool::new(false),
        });

        struct Ctx {
            zh_dict: CString,
            zh_model: CString,
            ja_dict: CString,
            ja_model: CString,
            user_dir: CString,
            zh_counter: *const ReadyCounter,
            ja_counter: *const ReadyCounter,
        }

        unsafe extern "C" fn make_lm_engine(lang: SebtypeLang, ud: *mut c_void) -> *mut SebtypeEngine {
            let ctx = &*(ud as *const Ctx);
            match lang {
                SebtypeLang::English => ptr::null_mut(),
                SebtypeLang::Chinese => {
                    let py_cfg = SebtypePinyinConfig {
                        dict_file: ctx.zh_dict.as_ptr(),
                        dict_offset: 0,
                        dict_length: 0,
                        user_dir: ctx.user_dir.as_ptr(),
                        touch: false,
                    };
                    let base = sebtype_engine_new_pinyin(&py_cfg);
                    let m_cfg = SebtypeChineseModelConfig {
                        model: ctx.zh_model.as_ptr(),
                        threads: 2,
                        rank_delay_ms: 0,
                        synchronous: false,
                        beam: 0,
                        readings: ptr::null(),
                        next_words: false,
                        field_text: false,
                        polling: false,
                        score_count: 0,
                        max_gen_syllables: 0,
                        model_offset: 0,
                        model_length: 0,
                    };
                    sebtype_engine_with_chinese_model(
                        base,
                        &m_cfg,
                        Some(on_ready),
                        ctx.zh_counter as *mut c_void,
                        Some(on_drop),
                    )
                }
                SebtypeLang::Japanese => {
                    let ja_cfg = SebtypeJapaneseConfig {
                        dict_file: ctx.ja_dict.as_ptr(),
                        dict_offset: 0,
                        dict_length: 0,
                        user_dir: ctx.user_dir.as_ptr(),
                        legacy_mozc_dir: ptr::null(),
                        touch: false,
                    };
                    let base = sebtype_engine_new_japanese(&ja_cfg);
                    let m_cfg = SebtypeJapaneseModelConfig {
                        model: ctx.ja_model.as_ptr(),
                        threads: 2,
                        rank_delay_ms: 0,
                        synchronous: false,
                        require_model: true,
                        next_words: false,
                        field_text: true,
                        polling: false,
                        beam: 0,
                        score_count: 0,
                        model_offset: 0,
                        model_length: 0,
                    };
                    sebtype_engine_with_japanese_model(
                        base,
                        &m_cfg,
                        Some(on_ready),
                        ctx.ja_counter as *mut c_void,
                        Some(on_drop),
                    )
                }
            }
        }

        unsafe {
            let mut ctx = Ctx {
                zh_dict: CString::new(zh_dict.to_str().unwrap()).unwrap(),
                zh_model: CString::new(zh_model.to_str().unwrap()).unwrap(),
                ja_dict: CString::new(ja_dict.to_str().unwrap()).unwrap(),
                ja_model: CString::new(ja_model.to_str().unwrap()).unwrap(),
                user_dir: CString::new(tmp.to_str().unwrap()).unwrap(),
                zh_counter: &*zh_counter,
                ja_counter: &*ja_counter,
            };
            let settings = sebtype_settings_default();
            let core = sebtype_core_new(
                Some(make_lm_engine),
                &mut ctx as *mut Ctx as *mut c_void,
                None,
                &settings,
            );

            sebtype_core_select_language(core, SebtypeLang::Chinese);
            for b in b"nihao" {
                assert!(sebtype_core_key(
                    core,
                    SebtypeKey { sym: *b as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
                ));
            }
            for _ in 0..200 {
                if zh_counter.hits.load(Ordering::SeqCst) > 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            assert!(zh_counter.hits.load(Ordering::SeqCst) > 0, "Chinese LM ready callback should fire");

            sebtype_core_select_language(core, SebtypeLang::Japanese);
            assert!(sebtype_core_ensure_engine(core, SebtypeLang::Japanese));
            assert!(sebtype_core_engine_available(core, SebtypeLang::Japanese));
            let ja_ctx = "音楽を";
            sebtype_core_set_context(
                core,
                ja_ctx.as_ptr() as *const c_char,
                ja_ctx.len(),
                ptr::null(),
                0,
                false,
            );
            for b in b"kiku" {
                assert!(sebtype_core_key(
                    core,
                    SebtypeKey { sym: *b as u32, mods: 0, release: false, x: -1, y: -1, repeat: false }
                ));
            }
            assert!(sebtype_core_key(
                core,
                SebtypeKey { sym: 0x20, mods: 0, release: false, x: -1, y: -1, repeat: false }
            ));
            for _ in 0..200 {
                if ja_counter.hits.load(Ordering::SeqCst) > 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            assert!(ja_counter.hits.load(Ordering::SeqCst) > 0, "Japanese LM ready callback should fire");

            sebtype_core_free(core);
            assert!(zh_counter.dropped.load(Ordering::SeqCst));
            assert!(ja_counter.dropped.load(Ordering::SeqCst));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reentrant_chore_returns_true_and_runs_follow_up() {
        use std::sync::atomic::AtomicU64;
        use sebtype_core::TimePoint;

        struct ChoreCtx {
            core: *mut SebtypeCore,
            first_runs: AtomicUsize,
            second_runs: AtomicUsize,
            drops: AtomicUsize,
        }

        unsafe extern "C" fn second_cb(ud: *mut c_void) {
            let ctx = &*(ud as *const ChoreCtx);
            ctx.second_runs.fetch_add(1, Ordering::SeqCst);
        }

        unsafe extern "C" fn first_cb(ud: *mut c_void) {
            let ctx = &*(ud as *const ChoreCtx);
            ctx.first_runs.fetch_add(1, Ordering::SeqCst);
            // Re-enter Core while executing the last pending chore and queue a second chore.
            sebtype_core_when_idle(
                ctx.core,
                SebtypeChore::Save,
                Some(second_cb),
                ud,
                Some(drop_cb),
            );
        }

        unsafe extern "C" fn drop_cb(ud: *mut c_void) {
            let ctx = &*(ud as *const ChoreCtx);
            ctx.drops.fetch_add(1, Ordering::SeqCst);
        }

        let now_secs = Arc::new(AtomicU64::new(0));
        let clk_now = Arc::clone(&now_secs);
        let clock: sebtype_core::Clock = Arc::new(move || TimePoint::from_secs(clk_now.load(Ordering::SeqCst)));

        let core_ptr = Box::into_raw(Box::new(SebtypeCore {
            core: Core::new(Box::new(|_| None), Settings::default(), clock),
            pending_chore: Arc::new(Mutex::new(None)),
        }));

        let ctx = Box::new(ChoreCtx {
            core: core_ptr,
            first_runs: AtomicUsize::new(0),
            second_runs: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
        });
        let ud = &*ctx as *const ChoreCtx as *mut c_void;

        unsafe {
            sebtype_core_when_idle(core_ptr, SebtypeChore::Deploy, Some(first_cb), ud, Some(drop_cb));

            // Before idle timeout, chore waits without executing.
            assert!(sebtype_core_run_chores(core_ptr));
            assert_eq!(ctx.first_runs.load(Ordering::SeqCst), 0);

            // Advance past Core::IDLE: first chore runs and reentrantly queues second chore,
            // so sebtype_core_run_chores MUST return true.
            now_secs.store(10, Ordering::SeqCst);
            assert!(sebtype_core_run_chores(core_ptr));
            assert_eq!(ctx.first_runs.load(Ordering::SeqCst), 1);
            assert_eq!(ctx.second_runs.load(Ordering::SeqCst), 0);
            assert_eq!(ctx.drops.load(Ordering::SeqCst), 1);
            assert!(sebtype_core_chores_wait(core_ptr));

            // Next run_chores executes the queued second chore and returns false.
            assert!(!sebtype_core_run_chores(core_ptr));
            assert_eq!(ctx.second_runs.load(Ordering::SeqCst), 1);
            assert_eq!(ctx.drops.load(Ordering::SeqCst), 2);
            assert!(!sebtype_core_chores_wait(core_ptr));

            sebtype_core_free(core_ptr);
        }
    }

    #[test]
    fn null_ready_cb_still_invokes_ready_drop_once() {
        let drops = AtomicUsize::new(0);
        unsafe extern "C" fn on_drop(ud: *mut c_void) {
            let c = &*(ud as *const AtomicUsize);
            c.fetch_add(1, Ordering::SeqCst);
        }
        let ud = &drops as *const AtomicUsize as *mut c_void;

        let zh_cfg = SebtypeChineseModelConfig {
            model: ptr::null(),
            threads: 1,
            rank_delay_ms: 0,
            synchronous: false,
            beam: 0,
            readings: ptr::null(),
            next_words: false,
            field_text: false,
            polling: false,
            score_count: 0,
            max_gen_syllables: 0,
            model_offset: 0,
            model_length: 0,
        };
        let ja_cfg = SebtypeJapaneseModelConfig {
            model: ptr::null(),
            threads: 1,
            rank_delay_ms: 0,
            synchronous: false,
            require_model: false,
            next_words: false,
            field_text: false,
            polling: false,
            beam: 0,
            score_count: 0,
            model_offset: 0,
            model_length: 0,
        };

        unsafe {
            // Valid base + null ready_cb -> ready_drop called exactly once.
            let zh = sebtype_engine_with_chinese_model(sebtype_engine_new_stub(), &zh_cfg, None, ud, Some(on_drop));
            assert_eq!(drops.load(Ordering::SeqCst), 1);
            sebtype_engine_free(zh);
            assert_eq!(drops.load(Ordering::SeqCst), 1);

            let ja = sebtype_engine_with_japanese_model(sebtype_engine_new_stub(), &ja_cfg, None, ud, Some(on_drop));
            assert_eq!(drops.load(Ordering::SeqCst), 2);
            sebtype_engine_free(ja);
            assert_eq!(drops.load(Ordering::SeqCst), 2);

            // Null base + null ready_cb -> ready_drop called exactly once (no double drop).
            assert!(sebtype_engine_with_chinese_model(ptr::null_mut(), &zh_cfg, None, ud, Some(on_drop)).is_null());
            assert_eq!(drops.load(Ordering::SeqCst), 3);
            assert!(sebtype_engine_with_japanese_model(ptr::null_mut(), &ja_cfg, None, ud, Some(on_drop)).is_null());
            assert_eq!(drops.load(Ordering::SeqCst), 4);
        }
    }
}
