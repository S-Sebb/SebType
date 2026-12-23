//! 9-key (T9 / 九宫格) syllable-prefix disambiguation sidebar ranker.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::dict::initial_id_of;
use crate::lattice::types::{
    desc_f32, skip_quotes, ArcKind, LockedSyllable, NineKeySidebarEntry, SylArc, WordArc,
    BACKOFF_PENALTY, MAX_NINE_KEY_SIDEBAR, WORD_PENALTY,
};
use crate::lattice::PinyinLattice;

impl PinyinLattice {
    pub(super) fn compute_nine_key_sidebar(
        &self,
        input: &str,
        syl_dag: &[Vec<SylArc>],
        lattice: &[Vec<WordArc>],
        locked_syls: &[LockedSyllable],
        unlocked_start: usize,
        top_leading_token: &str,
    ) -> Vec<NineKeySidebarEntry> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let Some(dict) = self.dict() else {
            return Vec::new();
        };
        if unlocked_start >= n {
            return Vec::new();
        }

        let start0 = skip_quotes(bytes, 0);
        const NEG_INF: f32 = -1e30;

        let active_prefix: &str = locked_syls
            .last()
            .filter(|last| {
                last.is_prefix && last.next_pos == last.raw_end && last.raw_start == unlocked_start
            })
            .map(|last| last.text.as_str())
            .unwrap_or("");

        let mut fwd_best = vec![NEG_INF; unlocked_start + 1];
        if start0 <= unlocked_start {
            fwd_best[start0] = 0.0;
        }
        for pos in start0..unlocked_start {
            if fwd_best[pos] <= NEG_INF * 0.5 {
                continue;
            }
            for a in &lattice[pos] {
                if (a.next_pos as usize) <= unlocked_start {
                    let step = a.effective_score()
                        - WORD_PENALTY
                        - if pos > start0 { BACKOFF_PENALTY } else { 0.0 };
                    fwd_best[a.next_pos as usize] =
                        fwd_best[a.next_pos as usize].max(fwd_best[pos] + step);
                }
            }
        }

        let mut back_best = vec![NEG_INF; n + 1];
        let mut back_clean = vec![false; n + 1];
        back_best[n] = 0.0;
        back_clean[n] = true;
        for pos in (unlocked_start..n).rev() {
            for a in &lattice[pos] {
                let np = a.next_pos as usize;
                if np > n || back_best[np] <= NEG_INF * 0.5 {
                    continue;
                }
                let clean = !a.has_passthrough && back_clean[np];
                let val = a.effective_score() - WORD_PENALTY - BACKOFF_PENALTY + back_best[np];
                if (clean && !back_clean[pos]) || (clean == back_clean[pos] && val > back_best[pos])
                {
                    back_clean[pos] = clean;
                    back_best[pos] = val;
                }
            }
        }

        struct ScoredEntry {
            entry: NineKeySidebarEntry,
            is_exact: bool,
            clean: bool,
            score: f32,
        }
        let mut by_syl: HashMap<u16, ScoredEntry> = HashMap::new();
        let mut seen_texts: HashSet<String> = HashSet::new();

        let prefix_base = if fwd_best[unlocked_start] > NEG_INF * 0.5 {
            fwd_best[unlocked_start]
        } else {
            0.0
        };
        for sa in &syl_dag[unlocked_start] {
            if sa.kind != ArcKind::Exact
                || sa.syl_id == 0
                || !self
                    .syl_trie_exists
                    .get(sa.syl_id as usize)
                    .copied()
                    .unwrap_or(false)
            {
                continue;
            }
            let txt = dict.syllable_text(sa.syl_id);
            if txt.len() == 1 && self.syl_best_unigram[sa.syl_id as usize] <= -9.0 {
                continue;
            }
            if !active_prefix.is_empty() && !txt.starts_with(active_prefix) {
                continue;
            }
            let np = sa.next_pos as usize;
            let clean = np <= n && back_clean[np];
            let sc = if clean {
                prefix_base + self.syl_best_unigram[sa.syl_id as usize]
                    - WORD_PENALTY
                    - BACKOFF_PENALTY
                    + back_best[np]
            } else {
                prefix_base + self.syl_best_unigram[sa.syl_id as usize] - 30.0
            };
            let entry = NineKeySidebarEntry {
                text: txt.to_owned(),
                raw_start: sa.start as usize,
                raw_end: sa.end as usize,
                next_pos: np,
                syl_id: sa.syl_id,
                init_id: sa.init_id,
                is_prefix: false,
            };
            match by_syl.get_mut(&sa.syl_id) {
                None => {
                    by_syl.insert(
                        sa.syl_id,
                        ScoredEntry {
                            entry,
                            is_exact: true,
                            clean,
                            score: sc,
                        },
                    );
                }
                Some(cur) => {
                    if (clean && !cur.clean) || (clean == cur.clean && sc > cur.score) {
                        cur.clean = clean;
                        cur.score = sc;
                    }
                }
            }
        }

        for pos in start0..=unlocked_start {
            if fwd_best[pos] <= NEG_INF * 0.5 {
                continue;
            }
            for a in &lattice[pos] {
                let np = a.next_pos as usize;
                if a.unlocked_syl_id == 0 || np > n || back_best[np] <= NEG_INF * 0.5 {
                    continue;
                }
                if let Some(cur) = by_syl.get_mut(&a.unlocked_syl_id) {
                    let clean = !a.has_passthrough && back_clean[np];
                    let val = fwd_best[pos] + a.effective_score()
                        - WORD_PENALTY
                        - if pos > start0 { BACKOFF_PENALTY } else { 0.0 }
                        + back_best[np];
                    if (clean && !cur.clean) || (clean == cur.clean && val > cur.score) {
                        cur.clean = clean;
                        cur.score = val;
                    }
                }
            }
        }

        let has_exact_at_unlocked = !by_syl.is_empty();
        let mut items: Vec<ScoredEntry> = Vec::with_capacity(by_syl.len() + 12);
        for se in by_syl.into_values() {
            seen_texts.insert(se.entry.text.clone());
            items.push(se);
        }

        let avail_len = bytes[unlocked_start..]
            .iter()
            .take_while(|&&b| b != b'\'')
            .count();
        let avail = &input[unlocked_start..unlocked_start + avail_len];
        let avail_reaches_end = unlocked_start + avail_len == n;
        let span_max = avail_len.min(5);
        for len in 1..=span_max {
            if !active_prefix.is_empty() && len <= active_prefix.len() {
                continue;
            }
            let sub = &input[unlocked_start..unlocked_start + len];
            let Some(pit) = self.nine_key_partial_prefix_map.get(sub) else {
                continue;
            };
            let end_pos = unlocked_start + len;
            let next_p = skip_quotes(bytes, end_pos);
            let reaches_end = end_pos == n;
            let clean = reaches_end || (next_p <= n && back_clean[next_p]);
            for pp in pit {
                if !active_prefix.is_empty() && !pp.text.starts_with(active_prefix) {
                    continue;
                }
                let iid = if matches!(pp.text.as_str(), "ch" | "sh" | "zh") || pp.text.len() == 1 {
                    initial_id_of(&pp.text)
                } else {
                    0
                };
                let (p_lo, p_hi) = dict.syllable_prefix_range(&pp.text);
                // Preserve real initials (`iid != 0`) across 9+ digit inputs (`224348664` ->
                // `b`/`c`), while restricting non-syllable partial stems (`jio` on `546`) strictly
                // to mid-syllable incomplete typing (`avail_reaches_end && len == avail_len`) so
                // `zhon`/`xion`/`zho`/`xio`/`din`/`tua`/`qion`/`qio` never leak.
                let syl_reachable = p_lo <= p_hi
                    && (iid != 0 || (avail_reaches_end && len == avail_len))
                    && (p_lo..=p_hi).any(|sid| {
                        if !self
                            .syl_trie_exists
                            .get(sid as usize)
                            .copied()
                            .unwrap_or(false)
                        {
                            return false;
                        }
                        let Some(sd) = self.syl_digits.get(sid as usize) else {
                            return false;
                        };
                        sd.len() > len
                            && ((iid != 0 && avail.starts_with(sd.as_str()))
                                || (avail_reaches_end
                                    && avail.len() < sd.len()
                                    && sd.starts_with(avail)))
                    });
                let has_dag_initial = iid != 0
                    && syl_dag[unlocked_start].iter().any(|sa| {
                        sa.kind == ArcKind::Initial
                            && sa.init_id == iid
                            && sa.end as usize == end_pos
                    });
                let abbr_reachable = iid != 0
                    && (has_dag_initial
                        || n <= 8
                        || next_p > end_pos
                        || (!has_exact_at_unlocked && len == 1));
                if !syl_reachable && !abbr_reachable {
                    continue;
                }
                if !seen_texts.insert(pp.text.clone()) {
                    continue;
                }
                let sc = pp.best_uni
                    + if reaches_end {
                        0.0
                    } else if clean {
                        back_best[next_p] - BACKOFF_PENALTY
                    } else {
                        -25.0
                    };
                items.push(ScoredEntry {
                    entry: NineKeySidebarEntry {
                        text: pp.text.clone(),
                        raw_start: unlocked_start,
                        raw_end: end_pos,
                        next_pos: next_p,
                        syl_id: 0,
                        init_id: iid,
                        is_prefix: true,
                    },
                    is_exact: false,
                    clean,
                    score: sc,
                });
            }
        }

        items.sort_by(|a, b| {
            let a_top = !top_leading_token.is_empty() && a.entry.text == top_leading_token;
            let b_top = !top_leading_token.is_empty() && b.entry.text == top_leading_token;
            b_top
                .cmp(&a_top)
                .then_with(|| b.is_exact.cmp(&a.is_exact))
                .then_with(|| b.clean.cmp(&a.clean))
                .then_with(|| {
                    if !a.is_exact {
                        b.entry.raw_end.cmp(&a.entry.raw_end)
                    } else {
                        Ordering::Equal
                    }
                })
                .then_with(|| {
                    if (a.score - b.score).abs() > 1e-4 {
                        desc_f32(a.score, b.score)
                    } else {
                        Ordering::Equal
                    }
                })
                .then_with(|| b.entry.raw_end.cmp(&a.entry.raw_end))
                .then_with(|| a.entry.text.cmp(&b.entry.text))
        });

        items
            .into_iter()
            .take(MAX_NINE_KEY_SIDEBAR)
            .map(|se| se.entry)
            .collect()
    }
}
