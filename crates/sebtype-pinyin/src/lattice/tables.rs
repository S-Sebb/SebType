//! Precomputed keyboard geometry, slip/typo, fuzzy-pinyin, and 9-key lookup tables for [`super::PinyinLattice`].

use std::cmp::Ordering;
use std::collections::HashMap;

use sebtype_core::{fuzzy, Layout};

use super::types::{
    desc_f32, FuzzyTarget, NineKeyPartialPrefix, SlipTarget, TouchKey, TouchLayout, FUZZY_COST,
    TOUCH_AMBIG_NEIGHBOR_D2, TOUCH_AMBIG_TYPED_D2, TOUCH_BASE_SLIP_PRIOR, TOUCH_BIAS_ALPHA,
    TOUCH_BIAS_MAX, TOUCH_BIAS_MIN_SAMPLES, TOUCH_BIAS_OUTLIER, TOUCH_DEADZONE_SQ,
    TOUCH_DIST_SCALE,
};
use super::PinyinLattice;
use crate::dict::{posting_reading_penalty, posting_word_id, to_nine_key_digits};

impl TouchLayout {
    pub(super) fn set_layout(&mut self, layout: &Layout) -> bool {
        let mut next = TouchLayout::default();
        for k in &layout.keys {
            if k.width <= 0 || k.height <= 0 {
                continue;
            }
            let letter = if (b'a' as u32..=b'z' as u32).contains(&k.code) {
                (k.code - b'a' as u32) as usize
            } else if (b'A' as u32..=b'Z' as u32).contains(&k.code) {
                (k.code - b'A' as u32) as usize
            } else {
                continue;
            };
            if !next.keys[letter].valid {
                next.keys[letter] = TouchKey {
                    cx: k.x as f32 + k.width as f32 * 0.5,
                    cy: k.y as f32 + k.height as f32 * 0.5,
                    inv_w: 1.0 / (k.width as f32),
                    inv_h: 1.0 / (k.height as f32),
                    valid: true,
                };
            }
        }
        next.valid = next.keys.iter().any(|k| k.valid);
        if next.valid == self.valid && next.keys == self.keys {
            return false;
        }
        // Geometry changed (portrait/landscape/resize): replace layout and reset thumb-offset EWMA.
        *self = next;
        true
    }

    pub(super) fn reset_bias(&mut self) {
        self.dx_bias = 0.0;
        self.dy_bias = 0.0;
        self.bias_samples = 0;
    }

    pub(super) fn observe_clean_taps(&mut self, raw: &str, taps: &[Option<(i32, i32)>]) {
        if !self.valid || taps.len() != raw.len() {
            return;
        }
        for (&b, &tap) in raw.as_bytes().iter().zip(taps.iter()) {
            if !b.is_ascii_lowercase() {
                continue;
            }
            let Some((tx, ty)) = tap else {
                continue;
            };
            let k = &self.keys[(b - b'a') as usize];
            if !k.valid {
                continue;
            }
            let rx = (tx as f32 - k.cx) * k.inv_w;
            let ry = (ty as f32 - k.cy) * k.inv_h;
            if rx.abs() > TOUCH_BIAS_OUTLIER || ry.abs() > TOUCH_BIAS_OUTLIER {
                continue;
            }
            self.dx_bias = (self.dx_bias * (1.0 - TOUCH_BIAS_ALPHA) + rx * TOUCH_BIAS_ALPHA)
                .clamp(-TOUCH_BIAS_MAX, TOUCH_BIAS_MAX);
            self.dy_bias = (self.dy_bias * (1.0 - TOUCH_BIAS_ALPHA) + ry * TOUCH_BIAS_ALPHA)
                .clamp(-TOUCH_BIAS_MAX, TOUCH_BIAS_MAX);
            self.bias_samples = self.bias_samples.saturating_add(1);
        }
    }

    #[inline]
    fn effective_bias(&self) -> (f32, f32) {
        if self.bias_samples >= TOUCH_BIAS_MIN_SAMPLES {
            (self.dx_bias, self.dy_bias)
        } else {
            (0.0, 0.0)
        }
    }

    #[inline]
    pub(super) fn dist_sq(&self, key_idx: usize, x: i32, y: i32) -> Option<f32> {
        let k = self.keys.get(key_idx)?;
        if !k.valid {
            return None;
        }
        let (bx, by) = self.effective_bias();
        let dx = (x as f32 - k.cx) * k.inv_w - bx;
        let dy = (y as f32 - k.cy) * k.inv_h - by;
        Some(dx * dx + dy * dy)
    }

    #[inline]
    pub(super) fn spatial_sub_cost(
        &self,
        typed_idx: usize,
        aimed_idx: usize,
        x: i32,
        y: i32,
    ) -> Option<f32> {
        if !self.valid {
            return None;
        }
        let d2_typed = self.dist_sq(typed_idx, x, y)?;
        let d2_aimed = self.dist_sq(aimed_idx, x, y)?;
        let eff_typed = (d2_typed - TOUCH_DEADZONE_SQ).max(0.0);
        Some(TOUCH_BASE_SLIP_PRIOR + TOUCH_DIST_SCALE * (d2_aimed - eff_typed).max(0.0))
    }

    pub(super) fn is_strong_border_tap(&self, typed_idx: usize, x: i32, y: i32) -> bool {
        if !self.valid {
            return false;
        }
        let Some(d2_typed) = self.dist_sq(typed_idx, x, y) else {
            return false;
        };
        if d2_typed < TOUCH_AMBIG_TYPED_D2 {
            return false;
        }
        let (bx, by) = self.effective_bias();
        for (other, k) in self.keys.iter().enumerate() {
            if other == typed_idx || !k.valid {
                continue;
            }
            let dx = (x as f32 - k.cx) * k.inv_w - bx;
            let dy = (y as f32 - k.cy) * k.inv_h - by;
            if dx * dx + dy * dy <= super::types::TOUCH_SPATIAL_NEIGHBOR_D2 {
                return true;
            }
        }
        false
    }

    pub(super) fn is_ambiguous_edge_tap(&self, typed_idx: usize, x: i32, y: i32) -> bool {
        if !self.valid {
            return false;
        }
        let Some(d2_typed) = self.dist_sq(typed_idx, x, y) else {
            return false;
        };
        if d2_typed <= TOUCH_AMBIG_TYPED_D2 {
            return false;
        }
        let (bx, by) = self.effective_bias();
        for (other, k) in self.keys.iter().enumerate() {
            if other == typed_idx || !k.valid {
                continue;
            }
            let dx = (x as f32 - k.cx) * k.inv_w - bx;
            let dy = (y as f32 - k.cy) * k.inv_h - by;
            if dx * dx + dy * dy < TOUCH_AMBIG_NEIGHBOR_D2 {
                return true;
            }
        }
        false
    }
}

impl PinyinLattice {
    pub(super) fn build_keyboard_model(&mut self) {
        const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
        let indent = [
            0.0f32,
            if self.touch { 0.5 } else { 0.25 },
            if self.touch { 1.5 } else { 0.75 },
        ];
        let row_pitch = if self.touch { 1.12f32 } else { 1.0 };
        let r_sub = if self.touch { 0.021f32 } else { 0.0165 };
        let r_omit = if self.touch { 0.0125f32 } else { 0.008 };
        let r_ins = if self.touch { 0.0042f32 } else { 0.0067 };
        let r_swap = if self.touch { 0.0024f32 } else { 0.002 };

        self.c_omit = -r_omit.ln();
        self.c_insert = -r_ins.ln();
        self.c_swap = -r_swap.ln();
        let c_sub = -r_sub.ln();

        let mut pos = [(0.0f32, 0.0f32); 26];
        for (r, row) in ROWS.iter().enumerate() {
            for (i, &ch) in row.iter().enumerate() {
                pos[(ch - b'a') as usize] = (indent[r] + i as f32, (r as f32) * row_pitch);
            }
        }

        for a in 0..26 {
            self.near_keys[a].clear();
            let mut w = [0.0f32; 26];
            let mut total = 0.0f32;
            let mut ranked: Vec<(f32, u8)> = Vec::new();
            for b in 0..26 {
                if a == b {
                    continue;
                }
                let dx = pos[a].0 - pos[b].0;
                let dy = pos[a].1 - pos[b].1;
                let d2 = dx * dx + dy * dy;
                if self.touch {
                    w[b] = (-d2 / (2.0 * 0.55 * 0.55)).exp() + 1e-4;
                    if d2 <= 1.85 * 1.85 {
                        ranked.push((d2, b as u8));
                    }
                } else {
                    w[b] = if d2 <= 1.25 * 1.25 { 1.0 } else { 1e-3 };
                    if d2 <= 1.25 * 1.25 {
                        ranked.push((d2, b as u8));
                    }
                }
                total += w[b];
            }
            for b in 0..26 {
                self.sub_cost[a][b] = if a == b {
                    0.0
                } else {
                    c_sub - (w[b] / total).ln()
                };
            }
            ranked.sort_by(|x, y| {
                x.0.partial_cmp(&y.0)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| x.1.cmp(&y.1))
            });
            self.near_keys[a].extend(ranked.into_iter().take(6).map(|(_, k)| k));
        }
    }

    pub(super) fn build_slip_map(&mut self) {
        self.slip_map.clear();
        let Some(dict) = self.dict.clone().filter(|d| d.valid()) else {
            return;
        };
        let n_syl = dict.syllable_count();
        self.slip_map.reserve(4096);

        let mut add_slip = |typed: String, target_id: u16, cost: f32| {
            let vec = self.slip_map.entry(typed).or_default();
            if let Some(t) = vec.iter_mut().find(|t| t.syl_id == target_id) {
                t.cost = t.cost.min(cost);
            } else {
                vec.push(SlipTarget {
                    syl_id: target_id,
                    cost,
                });
            }
        };

        for id in 1..=n_syl {
            let y = dict.syllable_text(id);
            let yb = y.as_bytes();
            let len = yb.len();
            // 1. Single-letter omission (never drop initial letter y[0]; len > 2).
            if len > 2 {
                for i in 1..len {
                    let mut s = String::with_capacity(len - 1);
                    s.push_str(&y[..i]);
                    s.push_str(&y[i + 1..]);
                    if s != y {
                        add_slip(s, id, self.c_omit);
                    }
                }
            }
            // 2. Single-letter doubling.
            for i in 0..len {
                let mut s = String::with_capacity(len + 1);
                s.push_str(&y[..i + 1]);
                s.push(yb[i] as char);
                s.push_str(&y[i + 1..]);
                if s != y {
                    add_slip(s, id, self.c_insert);
                }
            }
            // 3. Adjacent transposition.
            for i in 0..len.saturating_sub(1) {
                if yb[i] == yb[i + 1] {
                    continue;
                }
                let mut sb = yb.to_vec();
                sb.swap(i, i + 1);
                if let Ok(s) = String::from_utf8(sb) {
                    if s != y {
                        add_slip(s, id, self.c_swap);
                    }
                }
            }
        }
    }

    pub(super) fn build_fuzzy_map(&mut self) {
        self.fuzzy_string_map.clear();
        self.fuzzy_built = true;
        let Some(dict) = self.dict.clone().filter(|d| d.valid()) else {
            self.build_nine_key_fuzzy_map();
            return;
        };
        if self.fuzzy_mask == 0 {
            self.build_nine_key_fuzzy_map();
            return;
        }
        let n_syl = dict.syllable_count();
        self.fuzzy_string_map.reserve(1024);

        const INITIAL_PAIRS: [(u16, &str, &str); 7] = [
            (fuzzy::Z_ZH, "z", "zh"),
            (fuzzy::C_CH, "c", "ch"),
            (fuzzy::S_SH, "s", "sh"),
            (fuzzy::L_N, "l", "n"),
            (fuzzy::F_H, "f", "h"),
            (fuzzy::R_L, "r", "l"),
            (fuzzy::K_G, "k", "g"),
        ];

        for id in 1..=n_syl {
            let s = dict.syllable_text(id);
            let mut init_variants: Vec<String> = vec![s.to_owned()];
            let mut try_swap_prefix = |from: &str, to: &str| {
                if let Some(rest) = s.strip_prefix(from) {
                    if from.len() == 1
                        && matches!(from.as_bytes()[0], b'z' | b'c' | b's')
                        && s.as_bytes().get(1) == Some(&b'h')
                    {
                        return;
                    }
                    let mut v = String::with_capacity(to.len() + rest.len());
                    v.push_str(to);
                    v.push_str(rest);
                    init_variants.push(v);
                }
            };
            for &(flag, a, b) in &INITIAL_PAIRS {
                if (self.fuzzy_mask & flag) != 0 {
                    try_swap_prefix(a, b);
                    try_swap_prefix(b, a);
                }
            }

            let mut all_variants = init_variants.clone();
            for v in &init_variants {
                let mut add_final = |from: &str, to: &str| {
                    if let Some(stem) = v.strip_suffix(from) {
                        let mut nv = String::with_capacity(stem.len() + to.len());
                        nv.push_str(stem);
                        nv.push_str(to);
                        all_variants.push(nv);
                    }
                };
                let is_ian = v.ends_with("ian") || v.ends_with("iang");
                let is_uan = v.ends_with("uan") || v.ends_with("uang");
                if (self.fuzzy_mask & fuzzy::AN_ANG) != 0 && !is_ian && !is_uan {
                    add_final("an", "ang");
                    add_final("ang", "an");
                }
                if (self.fuzzy_mask & fuzzy::EN_ENG) != 0 {
                    add_final("en", "eng");
                    add_final("eng", "en");
                }
                if (self.fuzzy_mask & fuzzy::IN_ING) != 0 {
                    add_final("in", "ing");
                    add_final("ing", "in");
                }
                if (self.fuzzy_mask & fuzzy::IAN_IANG) != 0 {
                    add_final("ian", "iang");
                    add_final("iang", "ian");
                }
                if (self.fuzzy_mask & fuzzy::UAN_UANG) != 0 {
                    add_final("uan", "uang");
                    add_final("uang", "uan");
                }
            }

            for typed in all_variants {
                if typed.is_empty() || typed == s {
                    continue;
                }
                let dst = self.fuzzy_string_map.entry(typed).or_default();
                if !dst.iter().any(|ft| ft.syl_id == id) {
                    dst.push(FuzzyTarget {
                        syl_id: id,
                        cost: FUZZY_COST,
                    });
                }
            }
        }
        self.build_nine_key_fuzzy_map();
    }

    pub(super) fn build_nine_key_map(&mut self) {
        self.syl_best_unigram.clear();
        self.syl_trie_exists.clear();
        self.syl_digits.clear();
        self.init_best_unigram = [-15.0; 27];
        self.nine_key_exact_map.clear();
        self.nine_key_prefix_map.clear();
        self.nine_key_partial_prefix_map.clear();

        let Some(dict) = self.dict.clone().filter(|d| d.valid()) else {
            return;
        };

        let n_syl = dict.syllable_count();
        self.syl_best_unigram.resize(n_syl as usize + 1, -15.0);
        self.syl_trie_exists.resize(n_syl as usize + 1, false);
        self.syl_digits.resize(n_syl as usize + 1, String::new());

        for id in 1..=n_syl {
            let s = dict.syllable_text(id);
            let digits = to_nine_key_digits(s);
            if digits.is_empty() {
                continue;
            }
            self.syl_digits[id as usize] = digits.clone();

            if let Some(target) = dict.trie_step(0, id) {
                self.syl_trie_exists[id as usize] = true;
                let (pstart, pcount) = dict.postings_range(target);
                self.syl_best_unigram[id as usize] = if pcount > 0 {
                    let packed = dict.posting_at(pstart);
                    let wid = posting_word_id(packed);
                    dict.word_unigram(wid) - posting_reading_penalty(packed)
                } else {
                    -12.0
                };
                let iid = dict.syllable(id).init_id as usize;
                if iid < self.init_best_unigram.len() {
                    self.init_best_unigram[iid] =
                        self.init_best_unigram[iid].max(self.syl_best_unigram[id as usize]);
                }
            }

            self.nine_key_exact_map
                .entry(digits.clone())
                .or_default()
                .push(id);
            if self.syl_trie_exists[id as usize] {
                for plen in 1..digits.len() {
                    self.nine_key_prefix_map
                        .entry(digits[..plen].to_owned())
                        .or_default()
                        .push(id);
                }
            }
        }

        let mut partial_best: HashMap<String, f32> = HashMap::new();
        for id in 1..=n_syl {
            if !self.syl_trie_exists[id as usize] {
                continue;
            }
            let s = dict.syllable_text(id);
            for plen in 1..s.len() {
                let pfx = &s[..plen];
                let ex_id = dict.find_syllable(pfx);
                if ex_id != 0
                    && (ex_id as usize) < self.syl_trie_exists.len()
                    && self.syl_trie_exists[ex_id as usize]
                    && !(plen == 1 && self.syl_best_unigram[ex_id as usize] <= -9.0)
                {
                    continue;
                }
                let best = self.syl_best_unigram[id as usize];
                partial_best
                    .entry(pfx.to_owned())
                    .and_modify(|v| *v = v.max(best))
                    .or_insert(best);
            }
        }
        for (pfx, best_uni) in partial_best {
            let dpfx = to_nine_key_digits(&pfx);
            if dpfx.is_empty() {
                continue;
            }
            let (lo, hi) = dict.syllable_prefix_range(&pfx);
            if lo <= hi {
                self.nine_key_partial_prefix_map
                    .entry(dpfx)
                    .or_default()
                    .push(NineKeyPartialPrefix {
                        text: pfx,
                        best_uni,
                    });
            }
        }
        for vec in self.nine_key_partial_prefix_map.values_mut() {
            vec.sort_by(|a, b| {
                if (a.best_uni - b.best_uni).abs() > 1e-4 {
                    desc_f32(a.best_uni, b.best_uni)
                } else {
                    a.text.cmp(&b.text)
                }
            });
        }

        let exists = &self.syl_trie_exists;
        let best_uni = &self.syl_best_unigram;
        let by_syl_quality = |a: &u16, b: &u16| {
            let ai = *a as usize;
            let bi = *b as usize;
            exists[bi]
                .cmp(&exists[ai])
                .then_with(|| desc_f32(best_uni[ai], best_uni[bi]))
                .then_with(|| a.cmp(b))
        };
        for vec in self.nine_key_exact_map.values_mut() {
            vec.sort_by(by_syl_quality);
        }
        for vec in self.nine_key_prefix_map.values_mut() {
            vec.sort_by(by_syl_quality);
        }
    }

    pub(super) fn build_nine_key_fuzzy_map(&mut self) {
        self.nine_key_fuzzy_map.clear();
        if self.dict().is_none() || self.fuzzy_string_map.is_empty() {
            return;
        }
        for (typed, targets) in &self.fuzzy_string_map {
            let digits = to_nine_key_digits(typed);
            if digits.is_empty() {
                continue;
            }
            let exact = self.nine_key_exact_map.get(&digits);
            let dst = self.nine_key_fuzzy_map.entry(digits).or_default();
            for &ft in targets {
                if (ft.syl_id as usize) >= self.syl_trie_exists.len()
                    || !self.syl_trie_exists[ft.syl_id as usize]
                    || exact.is_some_and(|v| v.contains(&ft.syl_id))
                {
                    continue;
                }
                if let Some(ex) = dst.iter_mut().find(|x| x.syl_id == ft.syl_id) {
                    ex.cost = ex.cost.min(ft.cost);
                } else {
                    dst.push(ft);
                }
            }
        }
        let best_uni = &self.syl_best_unigram;
        for vec in self.nine_key_fuzzy_map.values_mut() {
            vec.sort_by(|a, b| {
                let sa = best_uni[a.syl_id as usize] - a.cost;
                let sb = best_uni[b.syl_id as usize] - b.cost;
                desc_f32(sa, sb).then_with(|| a.syl_id.cmp(&b.syl_id))
            });
        }
    }
}
