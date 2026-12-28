//! Process-global engine configuration, phone-specific settings overrides, and `Core` factory.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread;

use sebtype_core::{Core, Engine, Lang, PersonalWord, Settings};
use sebtype_english::{make_english, EnglishPaths};
use sebtype_japanese::{make_japanese, with_japanese_model, JapaneseModelPaths, JapanesePaths};
use sebtype_lm::{Model, ZhLm};
use sebtype_pinyin::{
    make_pinyin, make_pinyin_from_dict, with_chinese_model, ChineseModelPaths, PinyinDict,
    PinyinPaths,
};
use sebtype_wubi::{make_wubi, LmScorer, WubiPaths};

use crate::env::{on_chinese_ready, on_english_ready, on_japanese_ready};

/// Initial candidate window while the bar is collapsed (more fetched lazily on scroll/expand).
pub(crate) const INITIAL_CANDIDATES: i32 = 32;
/// Full candidate pool for scrolling and the expanded `CandidateGrid`.
pub(crate) const MAX_CANDIDATES: i32 = 128;

#[derive(Clone, Default)]
pub(crate) struct ChineseModelConfig {
    pub(crate) model: String,
    pub(crate) offset: i64,
    pub(crate) length: i64,
    pub(crate) threads: usize,
}

#[derive(Clone, Default)]
pub(crate) struct WubiDictConfig {
    pub(crate) file: String,
    pub(crate) offset: i64,
    pub(crate) length: i64,
}

#[derive(Clone, Default)]
pub(crate) struct EnginePaths {
    pub(crate) pinyin: PinyinPaths,
    pub(crate) wubi_dict: WubiDictConfig,
    pub(crate) japanese: JapanesePaths,
    pub(crate) english: EnglishPaths,
    pub(crate) chinese_model: ChineseModelConfig,
    pub(crate) japanese_model: JapaneseModelPaths,
}

type AssetKey = (String, i64, i64);

/// Lazily-loaded, process-shared read-only Chinese assets (`zh.dict` and `chinese.sblm`) so
/// running Pinyin and Wubi concurrently maps each file only once in RAM, while idle-unloading
/// both engines drops the last strong `Arc` and releases the mappings and heap allocations.
#[derive(Default)]
pub(crate) struct SharedChineseAssets {
    zh_dict: Mutex<Option<(AssetKey, Weak<PinyinDict>)>>,
    zh_model: Mutex<Option<(AssetKey, Weak<Model>)>>,
}

impl SharedChineseAssets {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn clear_zh_dict(&self) {
        *self.zh_dict.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn clear_zh_model(&self) {
        *self.zh_model.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn zh_dict(&self, file: &str, offset: i64, length: i64) -> Option<Arc<PinyinDict>> {
        if file.is_empty() {
            return None;
        }
        let mut slot = self.zh_dict.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(((f, o, l), weak)) = slot.as_ref() {
            if f == file && *o == offset && *l == length {
                if let Some(dict) = weak.upgrade() {
                    return Some(dict);
                }
            }
        }
        let mut dict = PinyinDict::new();
        if dict.open_file(file, offset, length) {
            let arc = Arc::new(dict);
            *slot = Some(((file.to_owned(), offset, length), Arc::downgrade(&arc)));
            Some(arc)
        } else {
            // Never permanently cache failed loads so subsequent retries can succeed.
            None
        }
    }

    pub(crate) fn zh_model(&self, file: &str, offset: i64, length: i64) -> Option<Arc<Model>> {
        if file.is_empty() {
            return None;
        }
        let mut slot = self.zh_model.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(((f, o, l), weak)) = slot.as_ref() {
            if f == file && *o == offset && *l == length {
                if let Some(model) = weak.upgrade() {
                    return Some(model);
                }
            }
        }
        let mut model = Model::new();
        if model.open_file(file, offset, length) {
            let arc = Arc::new(model);
            *slot = Some(((file.to_owned(), offset, length), Arc::downgrade(&arc)));
            Some(arc)
        } else {
            // Never permanently cache failed loads so subsequent retries can succeed.
            None
        }
    }
}

struct WubiLmShared {
    ready: AtomicBool,
    model: Mutex<Option<ZhLm>>,
}

struct WubiLmHandle {
    shared: Arc<WubiLmShared>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for WubiLmHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn make_wubi_with_lm(
    dict: WubiDictConfig,
    user_dir: String,
    pinyin_fallback: Option<Box<dyn Engine>>,
    shared_model: Option<Arc<Model>>,
    lm_threads: usize,
) -> Box<dyn Engine> {
    let lm_score = shared_model.map(|shared_model| {
        let shared = Arc::new(WubiLmShared {
            ready: AtomicBool::new(false),
            model: Mutex::new(None),
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let bg = Arc::clone(&shared);
        let bg_cancelled = Arc::clone(&cancelled);
        let threads = lm_threads.max(1);
        let loader = thread::Builder::new()
            .name("sebtype-wubi-lm".into())
            .spawn(move || {
                if !bg_cancelled.load(Ordering::Acquire) {
                    match ZhLm::from_model(shared_model, threads, true) {
                        Ok(model) => {
                            if !bg_cancelled.load(Ordering::Acquire) {
                                if let Ok(mut slot) = bg.model.lock() {
                                    if !bg_cancelled.load(Ordering::Acquire) {
                                        *slot = Some(model);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let _ = writeln!(
                                std::io::stderr(),
                                "sebtype-jni: Wubi zh_lm load failed: {e}"
                            );
                        }
                    }
                }
                bg.ready.store(true, Ordering::Release);
            })
            .ok();
        if loader.is_none() {
            shared.ready.store(true, Ordering::Release);
        }
        let handle = WubiLmHandle { shared, cancelled };
        Box::new(move |context: &str, texts: &[String]| -> Vec<f32> {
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
                    let _ = writeln!(
                        std::io::stderr(),
                        "sebtype-jni: Wubi zh_lm score failed: {e}"
                    );
                    Vec::new()
                }
            }
        }) as LmScorer
    });

    make_wubi(WubiPaths {
        dict_file: dict.file,
        dict_offset: dict.offset,
        dict_length: dict.length,
        user_dir,
        pinyin_fallback,
        lm_score,
    })
}

pub(crate) struct PhoneOptions {
    pub(crate) autocorrect: bool,
    pub(crate) double_space_period: bool,
    pub(crate) english_words: Vec<PersonalWord>,
}

impl Default for PhoneOptions {
    fn default() -> Self {
        let d = Settings::default();
        Self {
            autocorrect: d.autocorrect,
            double_space_period: d.double_space_period,
            english_words: Vec::new(),
        }
    }
}

pub(crate) struct BridgeState {
    pub(crate) core: Option<Core>,
    pub(crate) paths: Arc<Mutex<EnginePaths>>,
    pub(crate) shared: Arc<SharedChineseAssets>,
    pub(crate) phone_options: PhoneOptions,
}

impl BridgeState {
    pub(crate) fn new() -> Self {
        Self {
            core: None,
            paths: Arc::new(Mutex::new(EnginePaths::default())),
            shared: Arc::new(SharedChineseAssets::new()),
            phone_options: PhoneOptions::default(),
        }
    }

    pub(crate) fn for_phone(&self, mut s: Settings) -> Settings {
        s.commit_on_switch = false;
        s.autocorrect = self.phone_options.autocorrect;
        s.double_space_period = self.phone_options.double_space_period;
        s.english_words = self.phone_options.english_words.clone();
        s
    }
}

static STATE: OnceLock<Mutex<BridgeState>> = OnceLock::new();

#[inline]
pub(crate) fn lock_state() -> MutexGuard<'static, BridgeState> {
    STATE
        .get_or_init(|| Mutex::new(BridgeState::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn hw_model_threads() -> usize {
    // Cap at 3 threads: on 4+4 big.LITTLE clusters, 4T leaves no cluster core free
    // for UI/RenderThread and triggers barrier convoying.
    thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 3)
}

pub(crate) fn make_engine(
    paths: &Arc<Mutex<EnginePaths>>,
    shared: &Arc<SharedChineseAssets>,
    lang: Lang,
) -> Option<Box<dyn Engine>> {
    let snap = paths.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match lang {
        Lang::Chinese => {
            if snap.pinyin.dict_file.is_empty() {
                return None;
            }
            let user_dir = &snap.pinyin.user_dir;
            let base = match shared.zh_dict(
                &snap.pinyin.dict_file,
                snap.pinyin.dict_offset,
                snap.pinyin.dict_length,
            ) {
                Some(dict) => make_pinyin_from_dict(dict, user_dir, snap.pinyin.touch),
                None => make_pinyin(&snap.pinyin),
            };
            let Some(shared_model) = shared.zh_model(
                &snap.chinese_model.model,
                snap.chinese_model.offset,
                snap.chinese_model.length,
            ) else {
                return Some(base);
            };
            let cfg = ChineseModelPaths {
                shared_model: Some(shared_model),
                threads: snap.chinese_model.threads.max(1),
                readings: String::new(),
                next_words: true,
                field_text: true,
                polling: true,
                ..ChineseModelPaths::default()
            };
            Some(with_chinese_model(
                base,
                cfg,
                Some(Box::new(on_chinese_ready)),
            ))
        }
        Lang::Wubi => {
            if snap.wubi_dict.file.is_empty() {
                return None;
            }
            let pinyin_fallback = shared
                .zh_dict(
                    &snap.pinyin.dict_file,
                    snap.pinyin.dict_offset,
                    snap.pinyin.dict_length,
                )
                .map(|dict| make_pinyin_from_dict(dict, &snap.pinyin.user_dir, false));
            let shared_model = shared.zh_model(
                &snap.chinese_model.model,
                snap.chinese_model.offset,
                snap.chinese_model.length,
            );
            Some(make_wubi_with_lm(
                snap.wubi_dict,
                snap.pinyin.user_dir,
                pinyin_fallback,
                shared_model,
                snap.chinese_model.threads.max(1),
            ))
        }
        Lang::Japanese => {
            if snap.japanese.dict_file.is_empty() {
                return None;
            }
            let base = make_japanese(&snap.japanese);
            if snap.japanese_model.model.is_empty() {
                Some(base)
            } else {
                Some(with_japanese_model(
                    base,
                    snap.japanese_model,
                    Some(Arc::new(on_japanese_ready)),
                ))
            }
        }
        Lang::English => {
            if snap.english.dictionary.is_empty() {
                return None;
            }
            let mut english = snap.english;
            if english.threads == 0 {
                english.threads = hw_model_threads();
            }
            Some(make_english(english, Some(Arc::new(on_english_ready))))
        }
    }
}
