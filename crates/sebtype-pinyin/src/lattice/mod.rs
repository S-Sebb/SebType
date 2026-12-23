//! Chinese Pinyin syllable parser, fuzzy/typo matcher, word lattice, and Viterbi + A* decoder.

mod decode;
mod nine_key;
mod segment;
mod tables;
mod types;
mod viterbi;

use std::collections::HashMap;
use std::sync::Arc;

use sebtype_core::Layout;

use self::types::{FuzzyTarget, NineKeyPartialPrefix, SlipTarget, TouchLayout};
use crate::dict::PinyinDict;

pub use self::types::{DecodedCandidate, LockedSyllable, NineKeyDecodeResult, NineKeySidebarEntry};

/// Stateful Pinyin lattice decoder caching keyboard geometry, fuzzy rules, slip tables,
/// and 9-key syllable indices derived from a loaded [`PinyinDict`].
pub struct PinyinLattice {
    dict: Option<Arc<PinyinDict>>,
    touch: bool,
    touch_layout: TouchLayout,
    fuzzy_mask: u16,

    sub_cost: [[f32; 26]; 26],
    near_keys: [Vec<u8>; 26],
    c_omit: f32,
    c_insert: f32,
    c_swap: f32,

    slip_map: HashMap<String, Vec<SlipTarget>>,
    fuzzy_string_map: HashMap<String, Vec<FuzzyTarget>>,
    fuzzy_built: bool,

    syl_best_unigram: Vec<f32>,
    syl_trie_exists: Vec<bool>,
    syl_digits: Vec<String>,
    init_best_unigram: [f32; 27],
    nine_key_exact_map: HashMap<String, Vec<u16>>,
    nine_key_prefix_map: HashMap<String, Vec<u16>>,
    nine_key_partial_prefix_map: HashMap<String, Vec<NineKeyPartialPrefix>>,
    nine_key_fuzzy_map: HashMap<String, Vec<FuzzyTarget>>,
}

impl Default for PinyinLattice {
    fn default() -> Self {
        Self {
            dict: None,
            touch: false,
            touch_layout: TouchLayout::default(),
            fuzzy_mask: 0,
            sub_cost: [[0.0; 26]; 26],
            near_keys: std::array::from_fn(|_| Vec::new()),
            c_omit: 4.4,
            c_insert: 5.5,
            c_swap: 6.0,
            slip_map: HashMap::new(),
            fuzzy_string_map: HashMap::new(),
            fuzzy_built: false,
            syl_best_unigram: Vec::new(),
            syl_trie_exists: Vec::new(),
            syl_digits: Vec::new(),
            init_best_unigram: [-15.0; 27],
            nine_key_exact_map: HashMap::new(),
            nine_key_prefix_map: HashMap::new(),
            nine_key_partial_prefix_map: HashMap::new(),
            nine_key_fuzzy_map: HashMap::new(),
        }
    }
}

impl PinyinLattice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, dict: Arc<PinyinDict>, touch: bool) {
        self.dict = Some(dict);
        self.touch = touch;
        self.build_keyboard_model();
        self.build_slip_map();
        self.build_nine_key_map();
        self.build_fuzzy_map();
    }

    pub fn set_touch(&mut self, touch: bool) {
        if self.touch == touch {
            return;
        }
        self.touch = touch;
        self.build_keyboard_model();
        self.build_slip_map();
    }

    pub fn set_layout(&mut self, layout: &Layout) -> bool {
        self.touch_layout.set_layout(layout)
    }

    pub fn observe_clean_commit_taps(&mut self, raw: &str, taps: &[Option<(i32, i32)>]) {
        self.touch_layout.observe_clean_taps(raw, taps);
    }

    pub fn reset_touch_bias(&mut self) {
        self.touch_layout.reset_bias();
    }

    pub fn touch_bias(&self) -> (f32, f32, u32) {
        (
            self.touch_layout.dx_bias,
            self.touch_layout.dy_bias,
            self.touch_layout.bias_samples,
        )
    }

    pub fn set_fuzzy_mask(&mut self, mask: u16) {
        if self.fuzzy_mask == mask && self.fuzzy_built {
            return;
        }
        self.fuzzy_mask = mask;
        self.build_fuzzy_map();
    }

    #[inline]
    pub fn fuzzy_mask(&self) -> u16 {
        self.fuzzy_mask
    }

    #[inline]
    fn dict(&self) -> Option<&PinyinDict> {
        self.dict.as_deref().filter(|d| d.valid())
    }
}
