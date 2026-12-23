//! Prefix prediction (user store + TRIE BFS completions + symbols) and zero-query next-word
//! prediction for [`JaLattice`]. Apache-2.0, SebType.

use std::collections::HashSet;

use crate::dict::{
    append_utf8, has_kana_text, hiragana_to_katakana, is_katakana_text, UserPosInfo,
    CONN_INVALID_COST, SURF_EQ_KATAKANA, SURF_EQ_READING, TRIE_LEAF_BIT,
};
use crate::store::JaStore;

use super::{JaCandidate, JaLattice, PrevContext};

impl JaLattice {
    #[allow(clippy::too_many_arguments)]
    pub fn predict(
        &self,
        reading: &str,
        raw_ascii: &str,
        store: Option<&JaStore>,
        use_history: bool,
        max_candidates: i32,
        katakana_mode: bool,
        prev: PrevContext<'_>,
    ) -> Vec<JaCandidate> {
        let mut out = Vec::new();
        if reading.is_empty() || max_candidates <= 0 {
            return out;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<JaCandidate>, seen: &mut HashSet<String>, c: JaCandidate| {
                if c.text.is_empty() || out.len() as i32 >= max_candidates {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        let kata_active = katakana_mode && has_kana_text(reading);
        let exact_kata = if kata_active {
            hiragana_to_katakana(reading)
        } else {
            String::new()
        };
        let cost_cap = if kata_active {
            self.exact_kata_cost_cap()
        } else {
            0
        };

        // 1. User history & My words
        let mut non_kata_user = Vec::new();
        if let Some(store) = store {
            for um in store.lookup_prefix(reading, max_candidates as usize, kata_active) {
                if !use_history && um.learned && !um.my_word {
                    continue;
                }
                if !um.my_word && !um.learned {
                    continue;
                }
                let up = self
                    .valid_dict()
                    .map_or_else(UserPosInfo::default, |d| d.lookup_user_pos(um.pos_type));
                let c = JaCandidate {
                    text: um.surface,
                    reading: um.reading,
                    description: um.comment,
                    lid: up.lid,
                    rid: up.rid,
                    learned: um.learned,
                    my_word: um.my_word,
                    from_history: um.learned && !um.my_word,
                    ..Default::default()
                };
                if kata_active && c.text != exact_kata && !is_katakana_text(&c.text) {
                    non_kata_user.push(c);
                } else {
                    if kata_active
                        && !seen.contains(&exact_kata)
                        && !out.is_empty()
                        && (out.len() as i32) + 1 >= max_candidates
                        && c.text != exact_kata
                    {
                        continue;
                    }
                    push_unique(&mut out, &mut seen, c);
                }
            }
        }

        // 2. Exact conversions and TRIE prefix completions
        let sl = Self::slice_reading(reading);
        let next_bonus = Self::build_next_bonus_map(store, use_history, prev.surface);
        let mut pool: Vec<JaCandidate> = Vec::new();
        let mut kata_pool: Vec<JaCandidate> = Vec::new();
        let mut has_exact_kata_in_pool = false;
        let exact_count = if self.touch {
            max_candidates.min(6)
        } else {
            max_candidates.min(4)
        };
        if sl.m > 0 {
            let nbest = self.decode_n_best(
                reading,
                store,
                use_history,
                exact_count,
                prev.rid,
                0,
                prev.entry_id,
                prev.surface,
            );
            for mut c in nbest {
                if kata_active && (c.text == exact_kata || is_katakana_text(&c.text)) {
                    if c.text == exact_kata {
                        has_exact_kata_in_pool = true;
                        if c.cost > cost_cap {
                            c.cost = cost_cap;
                        }
                    }
                    kata_pool.push(c);
                } else {
                    pool.push(c);
                }
            }
        }

        // 3. Dictionary TRIE exact katakana lookup & prefix completions (BFS up to +8 kana deeper)
        if let (Some(dict), Some(cur)) = (self.valid_dict(), self.walk_trie(&sl)) {
            if kata_active {
                for eid in dict.postings_for(cur).iter() {
                    let e = dict.entry(eid);
                    if e.cost > 6800 {
                        break;
                    }
                    let surf = dict.entry_surface(eid, reading);
                    if surf.is_empty() {
                        continue;
                    }
                    if store.is_some_and(|st| st.is_suppressed(reading, &surf)) {
                        continue;
                    }
                    if surf != exact_kata && !is_katakana_text(&surf) {
                        continue;
                    }
                    let mut cost = e.cost as i32
                        + self.start_edge_cost(
                            prev.rid,
                            prev.entry_id,
                            Some(&next_bonus),
                            e.lid,
                            eid,
                            &surf,
                            false,
                            true,
                        )
                        + dict.conn_cost(e.rid, 0);
                    if surf == exact_kata {
                        has_exact_kata_in_pool = true;
                        if cost > cost_cap {
                            cost = cost_cap;
                        }
                    }
                    kata_pool.push(JaCandidate {
                        text: surf,
                        reading: reading.to_owned(),
                        cost,
                        entry_id: eid,
                        lid: e.lid,
                        rid: e.rid,
                        ..Default::default()
                    });
                }
            }

            if (2..=12).contains(&sl.m) && (cur & TRIE_LEAF_BIT) == 0 {
                struct BfsNode {
                    target: u32,
                    read_utf8: String,
                    depth: i32,
                }
                let mut q: Vec<BfsNode> = Vec::with_capacity(512);
                q.push(BfsNode {
                    target: cur,
                    read_utf8: reading.to_owned(),
                    depth: 0,
                });

                let mut head = 0usize;
                const MAX_DEPTH: i32 = 8;
                const MAX_VISITED: usize = 1500;

                let append_kana_id = |kid: u8, s: &mut String| -> bool {
                    if (1..=86).contains(&kid) {
                        append_utf8(0x3041 + (kid - 1) as u32, s);
                        return true;
                    }
                    if kid == 87 {
                        append_utf8(0x30FC, s);
                        return true;
                    }
                    false
                };

                while head < q.len() && q.len() < MAX_VISITED {
                    let bn_target = q[head].target;
                    let bn_depth = q[head].depth;
                    let bn_read = q[head].read_utf8.clone();
                    head += 1;

                    if bn_depth > 0 {
                        let posts = dict.postings_for(bn_target);
                        let mut taken_kata = 0usize;
                        let mut taken_other = 0usize;
                        for eid in posts.iter() {
                            if if kata_active {
                                taken_kata >= 2 && taken_other >= 2
                            } else {
                                taken_other >= 2
                            } {
                                break;
                            }
                            let e = dict.entry(eid);
                            if e.cost > 6800 {
                                break;
                            }
                            let surf = dict.entry_surface(eid, &bn_read);
                            if surf.is_empty() {
                                continue;
                            }
                            if store.is_some_and(|st| st.is_suppressed(&bn_read, &surf)) {
                                continue;
                            }
                            let is_kata = kata_active && is_katakana_text(&surf);
                            if kata_active {
                                if is_kata {
                                    if taken_kata >= 2 {
                                        continue;
                                    }
                                    taken_kata += 1;
                                } else {
                                    if taken_other >= 2 {
                                        continue;
                                    }
                                    taken_other += 1;
                                }
                            } else {
                                taken_other += 1;
                            }
                            let cost = e.cost as i32
                                + self.start_edge_cost(
                                    prev.rid,
                                    prev.entry_id,
                                    Some(&next_bonus),
                                    e.lid,
                                    eid,
                                    &surf,
                                    false,
                                    true,
                                )
                                + dict.conn_cost(e.rid, 0)
                                + bn_depth * 240
                                + 950;
                            let cand = JaCandidate {
                                text: surf,
                                reading: bn_read.clone(),
                                cost,
                                entry_id: eid,
                                lid: e.lid,
                                rid: e.rid,
                                ..Default::default()
                            };
                            if is_kata {
                                kata_pool.push(cand);
                            } else {
                                pool.push(cand);
                            }
                        }
                    }

                    if bn_depth < MAX_DEPTH && (bn_target & TRIE_LEAF_BIT) == 0 {
                        dict.trie_for_each_child(bn_target, |kid, child_target| {
                            if q.len() >= MAX_VISITED {
                                return;
                            }
                            let mut next_read = bn_read.clone();
                            if !append_kana_id(kid, &mut next_read) {
                                return;
                            }
                            q.push(BfsNode {
                                target: child_target,
                                read_utf8: next_read,
                                depth: bn_depth + 1,
                            });
                        });
                    }
                }
            }
        }

        if kata_active {
            if !has_exact_kata_in_pool {
                kata_pool.push(JaCandidate {
                    text: exact_kata.clone(),
                    reading: reading.to_owned(),
                    cost: cost_cap,
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    ..Default::default()
                });
            }
            let mut exact_kata_cost = cost_cap;
            for c in &kata_pool {
                if c.text == exact_kata && c.cost < exact_kata_cost {
                    exact_kata_cost = c.cost;
                }
            }
            let kata_tier = |c: &JaCandidate| -> i32 {
                if c.reading.len() > reading.len() && c.cost < exact_kata_cost {
                    0
                } else if c.text == exact_kata {
                    1
                } else {
                    2
                }
            };
            kata_pool.sort_by(|a, b| {
                kata_tier(a)
                    .cmp(&kata_tier(b))
                    .then_with(|| a.cost.cmp(&b.cost))
                    .then_with(|| a.reading.len().cmp(&b.reading.len()))
            });
            for c in &mut kata_pool {
                if c.text != exact_kata
                    && c.reading.len() <= reading.len()
                    && c.cost <= exact_kata_cost
                {
                    c.cost = exact_kata_cost + 1;
                }
            }
            for c in kata_pool {
                if !seen.contains(&exact_kata)
                    && !out.is_empty()
                    && (out.len() as i32) + 1 >= max_candidates
                    && c.text != exact_kata
                {
                    continue;
                }
                push_unique(&mut out, &mut seen, c);
            }
            for c in non_kata_user {
                push_unique(&mut out, &mut seen, c);
            }
        }

        pool.sort_by_key(|c| c.cost);

        // 4. Up to 3 exact-reading symbols/brackets/emoji right after top 4 pool candidates
        let mut sym_cands = Vec::new();
        if let Some(dict) = self.valid_dict() {
            for s in dict.lookup_symbols(reading) {
                if sym_cands.len() >= 3 {
                    break;
                }
                sym_cands.push(JaCandidate {
                    text: s.value.to_owned(),
                    reading: reading.to_owned(),
                    description: s.desc.to_owned(),
                    cursor_offset: s.cursor_offset,
                    lid: self.noun_pos,
                    rid: self.noun_pos,
                    ..Default::default()
                });
            }
        }

        let mut pool_emitted = 0usize;
        for c in pool {
            if pool_emitted == 4 && !sym_cands.is_empty() {
                for sc in sym_cands.drain(..) {
                    push_unique(&mut out, &mut seen, sc);
                }
            }
            push_unique(&mut out, &mut seen, c);
            pool_emitted += 1;
        }
        for sc in sym_cands {
            push_unique(&mut out, &mut seen, sc);
        }

        // 5. Fallback hiragana / katakana / raw ASCII
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: reading.to_owned(),
                reading: reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        push_unique(
            &mut out,
            &mut seen,
            JaCandidate {
                text: hiragana_to_katakana(reading),
                reading: reading.to_owned(),
                lid: self.noun_pos,
                rid: self.noun_pos,
                ..Default::default()
            },
        );
        if !raw_ascii.is_empty() {
            push_unique(
                &mut out,
                &mut seen,
                JaCandidate {
                    text: raw_ascii.to_owned(),
                    reading: reading.to_owned(),
                    lid: self.alpha_pos,
                    rid: self.alpha_pos,
                    ..Default::default()
                },
            );
        }

        out
    }

    pub fn next_words(
        &self,
        prev_surface: &str,
        prev_rid: u16,
        store: Option<&JaStore>,
        max_candidates: i32,
        prev_entry_id: u32,
    ) -> Vec<JaCandidate> {
        let mut out = Vec::new();
        if max_candidates <= 0 {
            return out;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let push_unique =
            |out: &mut Vec<JaCandidate>, seen: &mut HashSet<String>, c: JaCandidate| {
                if c.text.is_empty() || out.len() as i32 >= max_candidates {
                    return;
                }
                if seen.insert(c.text.clone()) {
                    out.push(c);
                }
            };

        // 1. User learned transitions
        if let Some(store) = store {
            if !prev_surface.is_empty() {
                for n in store.lookup_next(prev_surface, max_candidates as usize) {
                    push_unique(
                        &mut out,
                        &mut seen,
                        JaCandidate {
                            text: n.surface,
                            learned: true,
                            from_history: true,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // 2. Corpus word bigrams from ja.dict BIGR section
        if let Some(dict) = self.valid_dict() {
            if prev_entry_id != u32::MAX {
                let bigrs = dict.bigrams_for_entry(prev_entry_id);
                if !bigrs.is_empty() {
                    let mut sb: Vec<(i32, u32)> = Vec::with_capacity(bigrs.len());
                    for bt in bigrs.iter() {
                        if bt.next_entry_id >= dict.entry_count() {
                            continue;
                        }
                        let ne = dict.entry(bt.next_entry_id);
                        if (ne.surf_off & (SURF_EQ_READING | SURF_EQ_KATAKANA)) != 0 {
                            continue;
                        }
                        sb.push((bt.cost_delta as i32, bt.next_entry_id));
                    }
                    sb.sort_by_key(|&(delta, _)| delta);
                    for (delta, nid) in sb.into_iter().take(6) {
                        if out.len() as i32 >= max_candidates {
                            break;
                        }
                        let ne = dict.entry(nid);
                        let surf = dict.entry_surface(nid, "");
                        if surf.is_empty() {
                            continue;
                        }
                        push_unique(
                            &mut out,
                            &mut seen,
                            JaCandidate {
                                text: surf,
                                cost: delta,
                                entry_id: nid,
                                lid: ne.lid,
                                rid: ne.rid,
                                ..Default::default()
                            },
                        );
                    }
                }
            }

            // 3. Compatible suffixes / particles from SUFX scored with connection matrix
            if dict.suffix_count() > 0 {
                let n = dict.suffix_count().min(400);
                let mut scored: Vec<(i32, u32)> = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let Some(sv) = dict.suffix_at(i) else {
                        continue;
                    };
                    if sv.surface.is_empty() {
                        continue;
                    }
                    let cc = if prev_rid > 0 {
                        dict.conn_cost(prev_rid, sv.lid)
                    } else {
                        0
                    };
                    if cc >= CONN_INVALID_COST {
                        continue;
                    }
                    scored.push((cc + sv.cost as i32, i));
                }
                scored.sort_by_key(|&(score, _)| score);
                for (score, idx) in scored {
                    if out.len() as i32 >= max_candidates {
                        break;
                    }
                    let Some(sv) = dict.suffix_at(idx) else {
                        continue;
                    };
                    push_unique(
                        &mut out,
                        &mut seen,
                        JaCandidate {
                            text: sv.surface.to_owned(),
                            reading: sv.reading.to_owned(),
                            cost: score,
                            lid: sv.lid,
                            rid: sv.rid,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        out
    }
}
