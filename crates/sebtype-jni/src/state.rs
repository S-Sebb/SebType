//! Process-global engine configuration, phone-specific settings overrides, and `Core` factory.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;

use sebtype_core::{Core, Engine, Lang, PersonalWord, Settings};
use sebtype_english::{make_english, EnglishPaths};
use sebtype_japanese::{make_japanese, with_japanese_model, JapaneseModelPaths, JapanesePaths};
use sebtype_pinyin::{make_pinyin, with_chinese_model, ChineseModelPaths, PinyinPaths};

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
pub(crate) struct EnginePaths {
    pub(crate) pinyin: PinyinPaths,
    pub(crate) japanese: JapanesePaths,
    pub(crate) english: EnglishPaths,
    pub(crate) chinese_model: ChineseModelConfig,
    pub(crate) japanese_model: JapaneseModelPaths,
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
    pub(crate) phone_options: PhoneOptions,
}

impl BridgeState {
    pub(crate) fn new() -> Self {
        Self {
            core: None,
            paths: Arc::new(Mutex::new(EnginePaths::default())),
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

pub(crate) fn make_engine(paths: &Arc<Mutex<EnginePaths>>, lang: Lang) -> Option<Box<dyn Engine>> {
    let snap = paths.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match lang {
        Lang::Chinese => {
            if snap.pinyin.dict_file.is_empty() {
                return None;
            }
            let base = make_pinyin(&snap.pinyin);
            if snap.chinese_model.model.is_empty() {
                Some(base)
            } else {
                let cfg = ChineseModelPaths {
                    model: snap.chinese_model.model,
                    model_offset: snap.chinese_model.offset,
                    model_length: snap.chinese_model.length,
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
        Lang::Wubi => None,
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
