// Shared test fixtures and helpers for sebtype-japanese integration tests. Apache-2.0, SebType.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sebtype_core::{modifier, Engine, Key};
use sebtype_japanese::{
    crc32, encode_reading, hiragana_to_katakana, CONN_INVALID_BYTE, JA_DICT_VERSION,
    SURF_EQ_KATAKANA, SURF_EQ_READING, TRIE_LEAF_BIT,
};

pub const K_SPACE: u32 = 0x0020;
pub const K_BACK_SPACE: u32 = 0xff08;
pub const K_TAB: u32 = 0xff09;
pub const K_RETURN: u32 = 0xff0d;
pub const K_ESCAPE: u32 = 0xff1b;
pub const K_HOME: u32 = 0xff50;
pub const K_LEFT: u32 = 0xff51;
pub const K_UP: u32 = 0xff52;
pub const K_RIGHT: u32 = 0xff53;
pub const K_DOWN: u32 = 0xff54;
pub const K_PAGE_UP: u32 = 0xff55;
pub const K_PAGE_DOWN: u32 = 0xff56;
pub const K_END: u32 = 0xff57;
pub const K_F2: u32 = 0xffbf;
pub const K_F6: u32 = 0xffc3;
pub const K_F7: u32 = 0xffc4;
pub const K_F8: u32 = 0xffc5;
pub const K_F9: u32 = 0xffc6;
pub const K_F10: u32 = 0xffc7;
pub const K_DELETE: u32 = 0xffff;

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

pub fn repo_ja_dict() -> PathBuf {
    repo_root().join("data/japanese/ja.dict")
}

pub fn repo_ja_model() -> PathBuf {
    repo_root().join("engines/sebtype-lm/japanese.sblm")
}

pub fn type_ascii(e: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        let mods = if b.is_ascii_uppercase() {
            modifier::SHIFT
        } else {
            0
        };
        e.key(&Key::press(b as u32, mods));
    }
}

pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("sebtype_ja_rs_test_{tag}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create TempDir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn append_u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn append_i16(b: &mut Vec<u8>, v: i16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn append_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn append_u64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

pub fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut c = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            c |= 0x80;
        }
        out.push(c);
        if v == 0 {
            break;
        }
    }
}

pub fn pb_varint_field(out: &mut Vec<u8>, num: u32, v: u64) {
    pb_varint(out, (num as u64) << 3);
    pb_varint(out, v);
}

pub fn pb_bytes_field(out: &mut Vec<u8>, num: u32, v: &[u8]) {
    pb_varint(out, ((num as u64) << 3) | 2);
    pb_varint(out, v.len() as u64);
    out.extend_from_slice(v);
}

struct EntrySpec {
    reading: String,
    surface: String,
    lid: u16,
    rid: u16,
    cost: i16,
}

struct RcorSpec {
    err: String,
    corr: String,
    word: String,
}

struct SymSpec {
    reading: String,
    val: String,
    desc: String,
    kind: u8,
    cursor_off: i8,
}

struct UsrpSpec {
    pos_type: u16,
    lid: u16,
    rid: u16,
    cost: i16,
}

/// Full in-memory SBJA v1 binary fixture builder (matches `MiniJaDictBuilder` in `japanese_test.cpp`).
pub struct MiniJaDictBuilder {
    entries: Vec<EntrySpec>,
    conn: Vec<i16>,
    prefix_pen: Vec<u16>,
    suffix_pen: Vec<u16>,
    bnd: Vec<bool>,
    bigrams: BTreeMap<u32, Vec<(u32, i16)>>,
    suffixes: Vec<EntrySpec>,
    rcors: Vec<RcorSpec>,
    sknj_readings: Vec<(String, String)>,
    sknj_variants: Vec<(String, String)>,
    symbols: Vec<SymSpec>,
    user_pos: Vec<UsrpSpec>,
}

impl MiniJaDictBuilder {
    pub const POS_COUNT: u32 = 6;

    pub fn new() -> Self {
        let n = Self::POS_COUNT as usize;
        let mut b = Self {
            entries: Vec::new(),
            conn: vec![2048; n * n],
            prefix_pen: vec![0; n],
            suffix_pen: vec![0; n],
            bnd: vec![true; n * n],
            bigrams: BTreeMap::new(),
            suffixes: Vec::new(),
            rcors: Vec::new(),
            sknj_readings: Vec::new(),
            sknj_variants: Vec::new(),
            symbols: Vec::new(),
            user_pos: vec![
                UsrpSpec {
                    pos_type: 0,
                    lid: 1,
                    rid: 1,
                    cost: 2500,
                },
                UsrpSpec {
                    pos_type: 1,
                    lid: 1,
                    rid: 1,
                    cost: 2500,
                },
                UsrpSpec {
                    pos_type: 4,
                    lid: 5,
                    rid: 5,
                    cost: 1500,
                },
                UsrpSpec {
                    pos_type: 12,
                    lid: 1,
                    rid: 1,
                    cost: 1000,
                },
                UsrpSpec {
                    pos_type: 13,
                    lid: 1,
                    rid: 1,
                    cost: 2500,
                },
                UsrpSpec {
                    pos_type: 44,
                    lid: 1,
                    rid: 1,
                    cost: 1000,
                },
            ],
        };
        b.conn[0] = 0;
        b.set_conn(0, 1, 640);
        b.set_conn(0, 4, 704);
        b.set_conn(0, 5, 768);
        b.set_conn(1, 2, 128);
        b.set_conn(2, 1, 512);
        b.set_conn(2, 4, 448);
        b.set_conn(1, 3, 192);
        b.set_conn(4, 3, 192);
        b.set_conn(1, 0, 512);
        b.set_conn(2, 0, 1280);
        b.set_conn(3, 0, 256);
        b.set_conn(4, 0, 512);
        b.set_conn(5, 0, 512);

        b.prefix_pen[2] = 3000;
        b.prefix_pen[3] = 2500;

        b.bnd[n + 2] = false;
        b.bnd[5 * n + 2] = false;
        b.bnd[n + 3] = false;
        b.bnd[4 * n + 3] = false;
        b
    }

    /// Compact model-test variant (matches `MiniJaDict` in `japanese_model_test.cpp`).
    pub fn new_model_fixture() -> Self {
        let n = Self::POS_COUNT as usize;
        let mut b = Self {
            entries: Vec::new(),
            conn: vec![2048; n * n],
            prefix_pen: vec![0; n],
            suffix_pen: vec![0; n],
            bnd: vec![true; n * n],
            bigrams: BTreeMap::new(),
            suffixes: Vec::new(),
            rcors: Vec::new(),
            sknj_readings: Vec::new(),
            sknj_variants: Vec::new(),
            symbols: Vec::new(),
            user_pos: vec![
                UsrpSpec {
                    pos_type: 0,
                    lid: 1,
                    rid: 1,
                    cost: 2500,
                },
                UsrpSpec {
                    pos_type: 1,
                    lid: 1,
                    rid: 1,
                    cost: 2500,
                },
            ],
        };
        b.conn[0] = 0;
        b.set_conn(0, 1, 640);
        b.set_conn(0, 4, 704);
        b.set_conn(1, 2, 128);
        b.set_conn(2, 1, 512);
        b.set_conn(2, 4, 448);
        b.set_conn(1, 3, 192);
        b.set_conn(4, 3, 192);
        b.set_conn(1, 0, 512);
        b.set_conn(2, 0, 1024);
        b.set_conn(3, 0, 256);
        b.set_conn(4, 0, 512);

        b.bnd[n + 2] = false;
        b.bnd[n + 3] = false;
        b.bnd[4 * n + 3] = false;
        b
    }

    pub fn set_conn(&mut self, rid: u16, lid: u16, cost: i16) {
        self.conn[rid as usize * Self::POS_COUNT as usize + lid as usize] = cost;
    }

    pub fn add_entry(
        &mut self,
        reading: &str,
        surface: &str,
        lid: u16,
        rid: u16,
        cost: i16,
    ) -> u32 {
        let id = self.entries.len() as u32;
        self.entries.push(EntrySpec {
            reading: reading.to_owned(),
            surface: surface.to_owned(),
            lid,
            rid,
            cost,
        });
        id
    }

    pub fn add_bigram(&mut self, prev_id: u32, next_id: u32, delta: i16) {
        self.bigrams
            .entry(prev_id)
            .or_default()
            .push((next_id, delta));
    }

    pub fn add_suffix(&mut self, reading: &str, surface: &str, lid: u16, rid: u16, cost: i16) {
        self.suffixes.push(EntrySpec {
            reading: reading.to_owned(),
            surface: surface.to_owned(),
            lid,
            rid,
            cost,
        });
    }

    pub fn add_reading_correction(&mut self, err: &str, corr: &str, word: &str) {
        self.rcors.push(RcorSpec {
            err: err.to_owned(),
            corr: corr.to_owned(),
            word: word.to_owned(),
        });
    }

    pub fn add_single_kanji(&mut self, reading: &str, chars: &str) {
        self.sknj_readings
            .push((reading.to_owned(), chars.to_owned()));
    }

    pub fn add_variant(&mut self, target: &str, desc: &str) {
        self.sknj_variants
            .push((target.to_owned(), desc.to_owned()));
    }

    pub fn add_symbol(&mut self, reading: &str, val: &str, desc: &str, kind: u8, cursor_off: i8) {
        self.symbols.push(SymSpec {
            reading: reading.to_owned(),
            val: val.to_owned(),
            desc: desc.to_owned(),
            kind,
            cursor_off,
        });
    }

    pub fn build(&self) -> Vec<u8> {
        let mut strp = String::new();
        let mut str_offs: BTreeMap<String, u32> = BTreeMap::new();
        let mut intern = |s: &str| -> (u32, u16) {
            if s.is_empty() {
                return (0, 0);
            }
            if let Some(&off) = str_offs.get(s) {
                return (off, s.len() as u16);
            }
            let off = strp.len() as u32;
            strp.push_str(s);
            str_offs.insert(s.to_owned(), off);
            (off, s.len() as u16)
        };

        let mut entr_sec = Vec::new();
        append_u32(&mut entr_sec, self.entries.len() as u32);
        append_u32(&mut entr_sec, 0);
        append_u32(&mut entr_sec, 0);
        append_u32(&mut entr_sec, 0);

        let mut post_by_key: BTreeMap<Vec<u8>, Vec<u32>> = BTreeMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            let (off, len) = if e.surface == e.reading {
                (SURF_EQ_READING, 0)
            } else if e.surface == hiragana_to_katakana(&e.reading) {
                (SURF_EQ_KATAKANA, 0)
            } else {
                intern(&e.surface)
            };
            append_u32(&mut entr_sec, off);
            append_u16(&mut entr_sec, len);
            append_u16(&mut entr_sec, e.lid);
            append_u16(&mut entr_sec, e.rid);
            append_i16(&mut entr_sec, e.cost);

            let mut key = Vec::new();
            assert!(encode_reading(&e.reading, &mut key));
            post_by_key.entry(key).or_default().push(i as u32);
        }
        for vec in post_by_key.values_mut() {
            vec.sort_by_key(|&id| self.entries[id as usize].cost);
        }

        #[derive(Default)]
        struct TNode {
            ch: BTreeMap<u8, usize>,
            posts: Vec<u32>,
        }
        let mut tnodes = vec![TNode::default()];
        for (k, posts) in &post_by_key {
            let mut cur = 0usize;
            for &b in k {
                if let Some(&nxt) = tnodes[cur].ch.get(&b) {
                    cur = nxt;
                } else {
                    let nxt = tnodes.len();
                    tnodes[cur].ch.insert(b, nxt);
                    tnodes.push(TNode::default());
                    cur = nxt;
                }
            }
            tnodes[cur].posts = posts.clone();
        }

        let mut direct_leaf = vec![false; tnodes.len()];
        let mut remap = vec![usize::MAX; tnodes.len()];
        let mut kept = Vec::new();
        for i in 0..tnodes.len() {
            if i != 0 && tnodes[i].ch.is_empty() && tnodes[i].posts.len() == 1 {
                direct_leaf[i] = true;
            } else {
                remap[i] = kept.len();
                kept.push(i);
            }
        }

        let mut trie_nodes_buf = Vec::new();
        let mut edge_targets = Vec::new();
        let mut edge_keys = Vec::new();
        let mut posts_flat = Vec::new();
        for &old_idx in &kept {
            let cs = edge_targets.len() as u32;
            for (&b, &child_old) in &tnodes[old_idx].ch {
                let target = if direct_leaf[child_old] {
                    TRIE_LEAF_BIT | tnodes[child_old].posts[0]
                } else {
                    remap[child_old] as u32
                };
                edge_targets.push(target);
                edge_keys.push(b);
            }
            let ps = posts_flat.len() as u32;
            posts_flat.extend_from_slice(&tnodes[old_idx].posts);
            append_u32(&mut trie_nodes_buf, cs);
            append_u32(&mut trie_nodes_buf, ps);
            append_u16(&mut trie_nodes_buf, tnodes[old_idx].ch.len() as u16);
            append_u16(&mut trie_nodes_buf, tnodes[old_idx].posts.len() as u16);
        }

        let mut trie_sec = Vec::new();
        append_u32(&mut trie_sec, kept.len() as u32);
        append_u32(&mut trie_sec, edge_targets.len() as u32);
        append_u32(&mut trie_sec, 0);
        append_u32(&mut trie_sec, 0);
        trie_sec.extend_from_slice(&trie_nodes_buf);
        for t in &edge_targets {
            append_u32(&mut trie_sec, *t);
        }
        trie_sec.extend_from_slice(&edge_keys);

        let mut post_sec = Vec::new();
        for &p in &posts_flat {
            append_u32(&mut post_sec, p);
        }
        let strp_sec = strp.into_bytes();

        // CONN
        let pos_count = Self::POS_COUNT;
        let words_per_row = pos_count.div_ceil(64);
        let blocks_per_row = words_per_row.div_ceil(4);
        let row_mode = vec![2048i16; pos_count as usize];
        let mut row_val_start = vec![0u32; pos_count as usize];
        let mut row_block_rank = Vec::new();
        let mut bit_words = Vec::new();
        let mut non_mode_vals = Vec::new();
        for r in 0..pos_count as usize {
            row_val_start[r] = non_mode_vals.len() as u32;
            row_block_rank.push(0u16);
            let mut w = 0u64;
            for c in 0..pos_count as usize {
                let v = self.conn[r * pos_count as usize + c];
                if v != row_mode[r] {
                    w |= 1u64 << c;
                    let q = if v >= 29000 {
                        CONN_INVALID_BYTE
                    } else {
                        ((v as i32 + 32) / 64) as u8
                    };
                    non_mode_vals.push(q);
                }
            }
            bit_words.push(w);
        }
        let mut conn_sec = Vec::new();
        append_u32(&mut conn_sec, pos_count);
        append_u32(&mut conn_sec, words_per_row);
        append_u32(&mut conn_sec, blocks_per_row);
        append_u32(&mut conn_sec, non_mode_vals.len() as u32);
        append_u32(&mut conn_sec, 64);
        append_u32(&mut conn_sec, 0);
        append_u32(&mut conn_sec, 0);
        append_u32(&mut conn_sec, 0);
        for m in &row_mode {
            append_i16(&mut conn_sec, *m);
        }
        for s in &row_val_start {
            append_u32(&mut conn_sec, *s);
        }
        for rk in &row_block_rank {
            append_u16(&mut conn_sec, *rk);
        }
        while conn_sec.len() % 8 != 0 {
            conn_sec.push(0);
        }
        for w in &bit_words {
            append_u64(&mut conn_sec, *w);
        }
        conn_sec.extend_from_slice(&non_mode_vals);

        // BIGR
        let mut bigr_sec = Vec::new();
        let mut b_idx = Vec::new();
        let mut b_tgt = Vec::new();
        let mut total_bigr = 0u32;
        for (&pid, vec) in &self.bigrams {
            let mut sorted = vec.clone();
            sorted.sort();
            append_u32(&mut b_idx, pid);
            append_u32(&mut b_idx, total_bigr);
            append_u16(&mut b_idx, sorted.len() as u16);
            append_u16(&mut b_idx, 0);
            for (nid, d) in &sorted {
                append_u32(&mut b_tgt, *nid);
                append_i16(&mut b_tgt, *d);
                append_u16(&mut b_tgt, 0);
            }
            total_bigr += sorted.len() as u32;
        }
        append_u32(&mut bigr_sec, self.bigrams.len() as u32);
        append_u32(&mut bigr_sec, total_bigr);
        append_u32(&mut bigr_sec, 0);
        append_u32(&mut bigr_sec, 0);
        bigr_sec.extend_from_slice(&b_idx);
        bigr_sec.extend_from_slice(&b_tgt);

        // BNDS
        let bit_bytes = (pos_count * pos_count).div_ceil(8);
        let mut bnd_bits = vec![0u8; bit_bytes as usize];
        for r in 0..pos_count {
            for l in 0..pos_count {
                if self.bnd[(r * pos_count + l) as usize] {
                    let idx = (r * pos_count + l) as usize;
                    bnd_bits[idx >> 3] |= 1u8 << (idx & 7);
                }
            }
        }
        let mut bnds_sec = Vec::new();
        append_u32(&mut bnds_sec, pos_count);
        append_u32(&mut bnds_sec, pos_count);
        append_u32(&mut bnds_sec, pos_count);
        append_u32(&mut bnds_sec, bit_bytes);
        for &p in &self.prefix_pen {
            append_u16(&mut bnds_sec, p);
        }
        for &s in &self.suffix_pen {
            append_u16(&mut bnds_sec, s);
        }
        for i in 0..pos_count as u16 {
            append_u16(&mut bnds_sec, i);
        }
        for i in 0..pos_count as u16 {
            append_u16(&mut bnds_sec, i);
        }
        bnds_sec.extend_from_slice(&bnd_bits);

        // SUFX
        let mut sufx_pool = String::new();
        let mut sufx_recs = Vec::new();
        for s in &self.suffixes {
            let ro = sufx_pool.len() as u32;
            sufx_pool.push_str(&s.reading);
            let so = sufx_pool.len() as u32;
            sufx_pool.push_str(&s.surface);
            append_u32(&mut sufx_recs, ro);
            append_u32(&mut sufx_recs, so);
            append_u16(&mut sufx_recs, s.reading.len() as u16);
            append_u16(&mut sufx_recs, s.surface.len() as u16);
            append_u16(&mut sufx_recs, s.lid);
            append_u16(&mut sufx_recs, s.rid);
            append_i16(&mut sufx_recs, s.cost);
            append_u16(&mut sufx_recs, 0);
        }
        let mut sufx_sec = Vec::new();
        append_u32(&mut sufx_sec, self.suffixes.len() as u32);
        append_u32(&mut sufx_sec, sufx_pool.len() as u32);
        append_u32(&mut sufx_sec, 0);
        append_u32(&mut sufx_sec, 0);
        sufx_sec.extend_from_slice(&sufx_recs);
        sufx_sec.extend_from_slice(sufx_pool.as_bytes());

        // RCOR
        let mut rcor_sorted: Vec<&RcorSpec> = self.rcors.iter().collect();
        rcor_sorted.sort_by(|a, b| a.err.cmp(&b.err));
        let mut rcor_pool = String::new();
        let mut rcor_recs = Vec::new();
        for rc in &rcor_sorted {
            let eo = rcor_pool.len() as u32;
            rcor_pool.push_str(&rc.err);
            let co = rcor_pool.len() as u32;
            rcor_pool.push_str(&rc.corr);
            let wo = rcor_pool.len() as u32;
            rcor_pool.push_str(&rc.word);
            append_u32(&mut rcor_recs, eo);
            append_u32(&mut rcor_recs, co);
            append_u32(&mut rcor_recs, wo);
            append_u16(&mut rcor_recs, rc.err.len() as u16);
            append_u16(&mut rcor_recs, rc.corr.len() as u16);
            append_u16(&mut rcor_recs, rc.word.len() as u16);
            append_u16(&mut rcor_recs, 0);
        }
        let mut rcor_sec = Vec::new();
        append_u32(&mut rcor_sec, rcor_sorted.len() as u32);
        append_u32(&mut rcor_sec, rcor_pool.len() as u32);
        append_u32(&mut rcor_sec, 0);
        append_u32(&mut rcor_sec, 0);
        rcor_sec.extend_from_slice(&rcor_recs);
        rcor_sec.extend_from_slice(rcor_pool.as_bytes());

        // SKNJ
        let mut sk_r = self.sknj_readings.clone();
        sk_r.sort();
        let mut sk_v = self.sknj_variants.clone();
        sk_v.sort();
        let mut sk_pool = String::new();
        let mut sk_recs = Vec::new();
        for (r, chs) in &sk_r {
            let ro = sk_pool.len() as u32;
            sk_pool.push_str(r);
            let co = sk_pool.len() as u32;
            sk_pool.push_str(chs);
            append_u32(&mut sk_recs, ro);
            append_u32(&mut sk_recs, co);
            append_u16(&mut sk_recs, r.len() as u16);
            append_u16(&mut sk_recs, chs.len() as u16);
        }
        for (t, d) in &sk_v {
            let to = sk_pool.len() as u32;
            sk_pool.push_str(t);
            let doff = sk_pool.len() as u32;
            sk_pool.push_str(d);
            append_u32(&mut sk_recs, to);
            append_u32(&mut sk_recs, doff);
            append_u16(&mut sk_recs, t.len() as u16);
            append_u16(&mut sk_recs, d.len() as u16);
        }
        let mut sknj_sec = Vec::new();
        append_u32(&mut sknj_sec, sk_r.len() as u32);
        append_u32(&mut sknj_sec, sk_v.len() as u32);
        append_u32(&mut sknj_sec, sk_pool.len() as u32);
        append_u32(&mut sknj_sec, 0);
        sknj_sec.extend_from_slice(&sk_recs);
        sknj_sec.extend_from_slice(sk_pool.as_bytes());

        // SYMB
        let mut syms: Vec<&SymSpec> = self.symbols.iter().collect();
        syms.sort_by(|a, b| a.reading.cmp(&b.reading).then_with(|| a.kind.cmp(&b.kind)));
        let mut sym_pool = String::new();
        let mut sym_recs = Vec::new();
        for s in &syms {
            let ro = sym_pool.len() as u32;
            sym_pool.push_str(&s.reading);
            let vo = sym_pool.len() as u32;
            sym_pool.push_str(&s.val);
            let doff = sym_pool.len() as u32;
            sym_pool.push_str(&s.desc);
            append_u32(&mut sym_recs, ro);
            append_u32(&mut sym_recs, vo);
            append_u32(&mut sym_recs, doff);
            append_u16(&mut sym_recs, s.reading.len() as u16);
            append_u16(&mut sym_recs, s.val.len() as u16);
            append_u16(&mut sym_recs, s.desc.len() as u16);
            sym_recs.push(s.kind);
            sym_recs.push(s.cursor_off as u8);
        }
        let mut symb_sec = Vec::new();
        append_u32(&mut symb_sec, syms.len() as u32);
        append_u32(&mut symb_sec, sym_pool.len() as u32);
        append_u32(&mut symb_sec, 0);
        append_u32(&mut symb_sec, 0);
        symb_sec.extend_from_slice(&sym_recs);
        symb_sec.extend_from_slice(sym_pool.as_bytes());

        // USRP
        let mut usrp_sec = Vec::new();
        append_u32(&mut usrp_sec, self.user_pos.len() as u32);
        append_u32(&mut usrp_sec, 0);
        append_u32(&mut usrp_sec, 0);
        append_u32(&mut usrp_sec, 0);
        for u in &self.user_pos {
            append_u16(&mut usrp_sec, u.pos_type);
            append_u16(&mut usrp_sec, u.lid);
            append_u16(&mut usrp_sec, u.rid);
            append_i16(&mut usrp_sec, u.cost);
        }

        let secs: Vec<(&[u8; 4], Vec<u8>, u32)> = vec![
            (b"TRIE", trie_sec, kept.len() as u32),
            (b"POST", post_sec, posts_flat.len() as u32),
            (b"ENTR", entr_sec, self.entries.len() as u32),
            (b"STRP", strp_sec, strp_len_from_vec(&self.entries)),
            (b"CONN", conn_sec, pos_count),
            (b"BIGR", bigr_sec, total_bigr),
            (b"BNDS", bnds_sec, pos_count),
            (b"SUFX", sufx_sec, self.suffixes.len() as u32),
            (b"RCOR", rcor_sec, rcor_sorted.len() as u32),
            (b"SKNJ", sknj_sec, sk_r.len() as u32),
            (b"SYMB", symb_sec, syms.len() as u32),
            (b"USRP", usrp_sec, self.user_pos.len() as u32),
        ];

        let hdr_size = 24u32;
        let tbl_size = (secs.len() * 16) as u32;
        let mut cur = hdr_size + tbl_size;
        if !cur.is_multiple_of(8) {
            cur += 8 - (cur % 8);
        }
        let table_pad = (cur - (hdr_size + tbl_size)) as usize;

        let mut descs = Vec::new();
        let mut payload = Vec::new();
        for (tag, data, count) in secs {
            while !cur.is_multiple_of(8) {
                payload.push(0);
                cur += 1;
            }
            descs.extend_from_slice(tag);
            append_u32(&mut descs, cur);
            append_u32(&mut descs, data.len() as u32);
            append_u32(&mut descs, count);
            payload.extend_from_slice(&data);
            cur += data.len() as u32;
        }

        let mut file = Vec::new();
        file.extend_from_slice(b"SBJA");
        append_u32(&mut file, JA_DICT_VERSION);
        append_u32(&mut file, 0);
        append_u32(&mut file, cur);
        append_u32(&mut file, 0);
        append_u32(&mut file, 12);
        file.extend_from_slice(&descs);
        file.resize(file.len() + table_pad, 0);
        file.extend_from_slice(&payload);
        let crc = crc32(&file);
        file[16..20].copy_from_slice(&crc.to_le_bytes());
        file
    }
}

fn strp_len_from_vec(_entries: &[EntrySpec]) -> u32 {
    0
}

pub fn build_standard_fixture() -> Vec<u8> {
    let mut b = MiniJaDictBuilder::new();
    b.add_entry("わたし", "私", 1, 1, 3000);
    b.add_entry("わたし", "渡し", 1, 1, 5200);
    b.add_entry("わた", "綿", 1, 1, 4500);
    b.add_entry("し", "市", 1, 1, 4800);
    b.add_entry("しは", "支配", 1, 1, 6000);
    b.add_entry("は", "は", 2, 2, 1200);
    b.add_entry("が", "が", 2, 2, 1200);
    b.add_entry("を", "を", 2, 2, 1200);
    b.add_entry("がくせい", "学生", 1, 1, 2800);
    b.add_entry("です", "です", 3, 3, 1500);
    b.add_entry("にほんご", "日本語", 1, 1, 2600);
    b.add_entry("にほんご", "にほんご", 1, 1, 5500);
    b.add_entry("にほん", "日本", 5, 5, 2400);
    b.add_entry("ご", "語", 1, 1, 4000);
    b.add_entry("ご", "後", 1, 1, 4500);
    b.add_entry("とうきょう", "東京", 5, 5, 2500);
    b.add_entry("ありがと", "ありがと", 1, 1, 4800);
    b.add_entry("ありがとう", "ありがとう", 1, 1, 2200);
    b.add_entry("ありがとうございます", "ありがとうございます", 1, 1, 2400);
    b.add_entry("かめら", "カメラ", 1, 1, 3200);
    b.add_entry("はし", "橋", 1, 1, 3500);
    b.add_entry("はし", "箸", 1, 1, 3600);
    b.add_entry("わたる", "渡る", 4, 4, 3000);
    b.add_entry("たべる", "食べる", 4, 4, 3000);
    b.add_entry("きねん", "記念", 1, 1, 3100);
    b.add_entry("きんえん", "禁煙", 1, 1, 3100);
    b.add_entry("かっこ", "括弧", 1, 1, 4000);

    // Bigram: 橋 (id 20) -> 渡る (id 22)
    b.add_bigram(20, 22, -1200);
    b.add_suffix("は", "は", 2, 2, 100);
    b.add_suffix("です", "です", 3, 3, 150);
    b.add_suffix("。", "。", 3, 3, 50);
    b.add_reading_correction("ふいんき", "ふんいき", "雰囲気");
    b.add_single_kanji("あ", "亜阿愛");
    b.add_variant("阿", "唖の異体字");
    b.add_symbol("かっこ", "「」", "鉤括弧", 0, -1);
    b.add_symbol("にこ", "(^_^)", "顔文字", 1, 0);
    b.add_symbol("えがお", "😊", "絵文字", 2, 0);
    b.build()
}
