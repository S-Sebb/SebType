// Pinyin engine unit, hardening, and Wubi Z-key assist integration tests.
// Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sebtype_core::{fuzzy, keysym, modifier, Engine, Field, Key, KeyRect, Keys, Layout, Settings};
use sebtype_pinyin::{
    crc32, initial_id_of, make_pinyin, pack_abbr_key, to_nine_key_digits, DecodedCandidate,
    LearnedEntry, PinyinDict, PinyinLattice, PinyinPaths, SylEntry, UserStore,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype_pinyin_rust_{}_{}_{}",
            tag,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }
    fn str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_file(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn real_zh_dict_path() -> PathBuf {
    if let Ok(env_p) = std::env::var("SEBTYPE_TEST_ZH_DICT") {
        if !env_p.is_empty() {
            return PathBuf::from(env_p);
        }
    }
    repo_file("data/chinese/zh.dict")
}

fn type_str(eng: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
}

fn cp_count(s: &str) -> usize {
    s.chars().count()
}

fn write_dict_file(dir: &Path, bytes: &[u8], prefix_pad: usize) -> String {
    let p = dir.join("mini_zh.dict");
    let mut buf = Vec::with_capacity(prefix_pad + bytes.len());
    buf.resize(prefix_pad, 0xA5);
    buf.extend_from_slice(bytes);
    fs::write(&p, &buf).unwrap();
    p.to_string_lossy().into_owned()
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn align8(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(8) {
        buf.push(0);
    }
}

// Helper to build a valid SBZH v1 binary fixture completely in-process.
struct MiniDictBuilder {
    syls: Vec<String>,
    syl_to_id: BTreeMap<String, u16>,
    char_readings: BTreeMap<char, Vec<u16>>,
    words: Vec<(String, f32)>,
    word_index: BTreeMap<String, u32>,
    postings: Vec<(Vec<u16>, u32, u16)>,
    abbrs: BTreeMap<u32, Vec<(f32, u32)>>,
    bigrams: BTreeMap<u32, Vec<(u32, u16)>>,
    s2t_chars: Vec<(char, char)>,
    t2s_chars: Vec<(char, char)>,
    s2t_phrases: Vec<(String, String)>,
    t2s_phrases: Vec<(String, String)>,
    emojis: Vec<(String, String)>,
    latins: Vec<(String, String, i16, u8)>,
}

impl MiniDictBuilder {
    fn new() -> Self {
        const SYLS: &[&str] = &[
            "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng",
            "bi", "bian", "bin", "bing", "bu", "ca", "cai", "can", "cang", "cha", "chai", "chan",
            "chang", "chao", "che", "chen", "cheng", "chi", "chong", "chu", "chun", "ci", "cun",
            "da", "dai", "dan", "dang", "dao", "de", "di", "dian", "dou", "dong", "du", "duan",
            "duo", "e", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fu", "ga",
            "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou", "gu", "gua", "guan",
            "guang", "guo", "ha", "hai", "han", "hang", "hao", "he", "hen", "heng", "hong", "hou",
            "hu", "hua", "huan", "huang", "hui", "ji", "jia", "jian", "jiang", "jiao", "jie",
            "jin", "jing", "jiu", "ju", "jue", "ka", "kai", "kan", "kang", "ke", "ken", "keng",
            "kong", "ku", "kuai", "kuan", "kuang", "la", "lai", "lan", "lang", "lao", "le", "lei",
            "li", "lian", "liang", "lin", "ling", "liu", "long", "lu", "luan", "lv", "lve", "m",
            "ma", "mai", "man", "mang", "mao", "me", "mei", "men", "meng", "mi", "mian", "min",
            "ming", "mo", "mu", "na", "nai", "nan", "nang", "ne", "nei", "nen", "neng", "ni",
            "nian", "niang", "nin", "ning", "niu", "nu", "nuan", "nv", "nve", "o", "pa", "pan",
            "pang", "pi", "pian", "pin", "ping", "po", "pu", "qi", "qian", "qiang", "qing", "qu",
            "quan", "que", "ran", "rang", "re", "ren", "reng", "ri", "rong", "ru", "ruan", "sa",
            "san", "sang", "se", "sen", "seng", "sha", "shan", "shang", "she", "shei", "shen",
            "sheng", "shi", "shou", "shu", "shua", "shuan", "shuang", "shui", "shuo", "si", "song",
            "su", "suan", "ta", "tai", "tan", "tang", "te", "teng", "ti", "tian", "ting", "tong",
            "tou", "tu", "tuan", "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu",
            "xi", "xia", "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xu", "xuan",
            "xue", "xun", "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yong", "you",
            "yu", "yuan", "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zen", "zeng",
            "zha", "zhan", "zhang", "zhao", "zhe", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu",
            "zhuan", "zhuang", "zi", "zong", "zou", "zu", "zuan", "zuo",
        ];
        let mut syls: Vec<String> = SYLS.iter().map(|s| s.to_string()).collect();
        syls.sort();
        syls.dedup();
        let mut syl_to_id = BTreeMap::new();
        for (i, s) in syls.iter().enumerate() {
            syl_to_id.insert(s.clone(), (i + 1) as u16);
        }
        Self {
            syls,
            syl_to_id,
            char_readings: BTreeMap::new(),
            words: Vec::new(),
            word_index: BTreeMap::new(),
            postings: Vec::new(),
            abbrs: BTreeMap::new(),
            bigrams: BTreeMap::new(),
            s2t_chars: Vec::new(),
            t2s_chars: Vec::new(),
            s2t_phrases: Vec::new(),
            t2s_phrases: Vec::new(),
            emojis: Vec::new(),
            latins: Vec::new(),
        }
    }

    fn ensure_word(&mut self, text: &str, log_p: f32) -> u32 {
        if let Some(&wid) = self.word_index.get(text) {
            self.words[wid as usize].1 = self.words[wid as usize].1.max(log_p);
            return wid;
        }
        let wid = self.words.len() as u32;
        self.words.push((text.to_string(), log_p));
        self.word_index.insert(text.to_string(), wid);
        wid
    }

    fn add_char(&mut self, utf8: &str, readings: &[&str], log_p: f32) {
        let cps: Vec<char> = utf8.chars().collect();
        assert_eq!(cps.len(), 1);
        let cp = cps[0];
        let rlist = self.char_readings.entry(cp).or_default();
        for &r in readings {
            let sid = *self
                .syl_to_id
                .get(r)
                .unwrap_or_else(|| panic!("bad syl {r}"));
            if !rlist.contains(&sid) {
                rlist.push(sid);
            }
        }
        let wid = self.ensure_word(utf8, log_p);
        for (i, &r) in readings.iter().enumerate() {
            let sid = self.syl_to_id[r];
            self.postings
                .push((vec![sid], wid, if i == 0 { 0 } else { 128 }));
        }
    }

    fn add_word(&mut self, utf8: &str, syls: &[&str], log_p: f32) -> u32 {
        self.add_word_opt(utf8, syls, log_p, true)
    }

    fn add_word_opt(&mut self, utf8: &str, syls: &[&str], log_p: f32, add_abbr: bool) -> u32 {
        let cps: Vec<char> = utf8.chars().collect();
        for (i, &cp) in cps.iter().enumerate() {
            if i < syls.len() {
                let sid = *self
                    .syl_to_id
                    .get(syls[i])
                    .unwrap_or_else(|| panic!("bad syl {}", syls[i]));
                let rlist = self.char_readings.entry(cp).or_default();
                if !rlist.contains(&sid) {
                    rlist.push(sid);
                }
            }
        }
        let wid = self.ensure_word(utf8, log_p);
        let sids: Vec<u16> = syls.iter().map(|&s| self.syl_to_id[s]).collect();
        self.postings.push((sids.clone(), wid, 0));
        if add_abbr && sids.len() >= 2 && sids.len() <= 4 {
            let inits: Vec<u8> = syls.iter().take(4).map(|&s| initial_id_of(s)).collect();
            let key = pack_abbr_key(&inits);
            self.abbrs.entry(key).or_default().push((log_p, wid));
        }
        wid
    }

    fn add_bigram(&mut self, prev_wid: u32, next_wid: u32, log_p: f32) {
        let q6 = ((-log_p * 64.0).round() as i32).clamp(0, 4095) as u16;
        self.bigrams
            .entry(prev_wid)
            .or_default()
            .push((next_wid, q6));
    }

    fn add_s2t_char(&mut self, s: &str, t: &str) {
        self.s2t_chars
            .push((s.chars().next().unwrap(), t.chars().next().unwrap()));
    }
    fn add_t2s_char(&mut self, t: &str, s: &str) {
        self.t2s_chars
            .push((t.chars().next().unwrap(), s.chars().next().unwrap()));
    }
    fn add_s2t_phrase(&mut self, s: &str, t: &str) {
        self.s2t_phrases.push((s.to_string(), t.to_string()));
    }
    fn add_t2s_phrase(&mut self, t: &str, s: &str) {
        self.t2s_phrases.push((t.to_string(), s.to_string()));
    }
    fn add_emoji(&mut self, word: &str, emojis: &str) {
        self.emojis.push((word.to_string(), emojis.to_string()));
    }
    fn add_latin(&mut self, key: &str, val: &str, score: f32, kind: u8) {
        let q8 = (score * 256.0).round() as i16;
        self.latins
            .push((key.to_string(), val.to_string(), q8, kind));
    }

    fn build(&self) -> Vec<u8> {
        let final_of = |s: &str| -> u8 {
            if s.ends_with("iang") {
                8
            } else if s.ends_with("ian") {
                7
            } else if s.ends_with("uang") {
                10
            } else if s.ends_with("uan") {
                9
            } else if s.ends_with("ang") {
                2
            } else if s.ends_with("an") {
                1
            } else if s.ends_with("eng") {
                4
            } else if s.ends_with("en") {
                3
            } else if s.ends_with("ing") {
                6
            } else if s.ends_with("in") {
                5
            } else {
                0
            }
        };

        // 1. SYLB (12 bytes per SylEntry: [u8; 8], len, init_id, final_id, pad)
        let mut sylb = Vec::new();
        sylb.extend_from_slice(&[0u8; 12]);
        for s in &self.syls {
            let mut text = [0u8; 8];
            let n = s.len().min(7);
            text[..n].copy_from_slice(&s.as_bytes()[..n]);
            sylb.extend_from_slice(&text);
            sylb.push(s.len() as u8);
            sylb.push(initial_id_of(s));
            sylb.push(final_of(s));
            sylb.push(0);
        }

        // 2. CHAR
        let mut char_cps: Vec<u32> = Vec::new();
        let mut cp_to_cid: BTreeMap<char, u16> = BTreeMap::new();
        for &cp in self.char_readings.keys() {
            cp_to_cid.insert(cp, char_cps.len() as u16);
            char_cps.push(cp as u32);
        }
        let mut read_offs: Vec<u32> = vec![0];
        let mut read_syls: Vec<u16> = Vec::new();
        for rlist in self.char_readings.values() {
            read_syls.extend_from_slice(rlist);
            read_offs.push(read_syls.len() as u32);
        }
        let mut char_sec = Vec::new();
        push_u32(&mut char_sec, char_cps.len() as u32);
        push_u32(&mut char_sec, read_syls.len() as u32);
        push_u32(&mut char_sec, 0);
        push_u32(&mut char_sec, 0);
        for &cp in &char_cps {
            push_u32(&mut char_sec, cp);
        }
        for &o in &read_offs {
            push_u32(&mut char_sec, o);
        }
        for &s in &read_syls {
            push_u16(&mut char_sec, s);
        }

        // 3. WORD
        let mut wmetas: Vec<(u32, u16, i16)> = Vec::new();
        let mut wchars: Vec<u16> = Vec::new();
        for (text, log_p) in &self.words {
            let cps: Vec<char> = text.chars().collect();
            let q8 = ((*log_p * 256.0).round() as i32).clamp(-32767, 0) as i16;
            wmetas.push((wchars.len() as u32, cps.len() as u16, q8));
            for cp in cps {
                wchars.push(cp_to_cid[&cp]);
            }
        }
        let mut word_sec = Vec::new();
        push_u32(&mut word_sec, wmetas.len() as u32);
        push_u32(&mut word_sec, wchars.len() as u32);
        push_u32(&mut word_sec, 0);
        push_u32(&mut word_sec, 0);
        for &(co, cl, lp) in &wmetas {
            push_u32(&mut word_sec, co);
            push_u16(&mut word_sec, cl);
            push_i16(&mut word_sec, lp);
        }
        for &c in &wchars {
            push_u16(&mut word_sec, c);
        }

        // 4 & 5. TRIE + POST (with MSB=1 leaf optimization)
        #[derive(Default)]
        struct NodeBuild {
            children: BTreeMap<u16, u32>,
            posts: Vec<(f32, u32, u16)>,
        }
        let mut nodes: Vec<NodeBuild> = vec![NodeBuild::default()];
        for (syls, wid, pen_q6) in &self.postings {
            let mut cur = 0usize;
            for &sid in syls {
                let next = if let Some(&c) = nodes[cur].children.get(&sid) {
                    c as usize
                } else {
                    let id = nodes.len() as u32;
                    nodes.push(NodeBuild::default());
                    nodes[cur].children.insert(sid, id);
                    id as usize
                };
                cur = next;
            }
            let eff = self.words[*wid as usize].1 - (*pen_q6 as f32) / 64.0;
            nodes[cur].posts.push((-eff, *wid, *pen_q6));
        }
        let mut clean_posts: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
        for (i, node) in nodes.iter_mut().enumerate() {
            node.posts
                .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            let mut seen_w = Vec::new();
            for &(_, wid, pen) in &node.posts {
                if seen_w.contains(&wid) {
                    continue;
                }
                seen_w.push(wid);
                clean_posts[i].push((wid & 0xFFFFF) | (((pen as u32) & 0xFFF) << 20));
            }
        }
        let mut old_to_new: BTreeMap<u32, u32> = BTreeMap::new();
        let mut kept: Vec<u32> = Vec::new();
        for i in 0..nodes.len() as u32 {
            if i == 0
                || !nodes[i as usize].children.is_empty()
                || clean_posts[i as usize].len() != 1
            {
                old_to_new.insert(i, kept.len() as u32);
                kept.push(i);
            }
        }
        let mut all_posts: Vec<u32> = Vec::new();
        let mut leaf_post_idx: BTreeMap<u32, u32> = BTreeMap::new();
        for i in 0..nodes.len() as u32 {
            if !old_to_new.contains_key(&i) {
                leaf_post_idx.insert(i, all_posts.len() as u32);
                all_posts.push(clean_posts[i as usize][0]);
            }
        }
        let mut tnodes: Vec<(u32, u32, u16, u16)> = Vec::new();
        let mut edge_tgt: Vec<u32> = Vec::new();
        let mut edge_syl: Vec<u16> = Vec::new();
        const LEAF_BIT: u32 = 0x8000_0000;
        for &old_id in &kept {
            let child_start = edge_tgt.len() as u32;
            for (&sid, &child_old) in &nodes[old_id as usize].children {
                edge_syl.push(sid);
                let tgt = if let Some(&new_id) = old_to_new.get(&child_old) {
                    new_id
                } else {
                    LEAF_BIT | leaf_post_idx[&child_old]
                };
                edge_tgt.push(tgt);
            }
            let child_count = nodes[old_id as usize].children.len() as u16;
            let post_start = all_posts.len() as u32;
            all_posts.extend_from_slice(&clean_posts[old_id as usize]);
            let post_count = clean_posts[old_id as usize].len() as u16;
            tnodes.push((child_start, post_start, child_count, post_count));
        }
        let mut trie_sec = Vec::new();
        push_u32(&mut trie_sec, tnodes.len() as u32);
        push_u32(&mut trie_sec, edge_tgt.len() as u32);
        push_u32(&mut trie_sec, 0);
        push_u32(&mut trie_sec, 0);
        for &(cs, ps, cc, pc) in &tnodes {
            push_u32(&mut trie_sec, cs);
            push_u32(&mut trie_sec, ps);
            push_u16(&mut trie_sec, cc);
            push_u16(&mut trie_sec, pc);
        }
        for &t in &edge_tgt {
            push_u32(&mut trie_sec, t);
        }
        for &s in &edge_syl {
            push_u16(&mut trie_sec, s);
        }
        let mut post_sec = Vec::new();
        for &p in &all_posts {
            push_u32(&mut post_sec, p);
        }

        // 6. ABBR
        let mut aentries: Vec<(u32, u32, u32)> = Vec::new();
        let mut awids: Vec<u32> = Vec::new();
        for (&key, vec) in &self.abbrs {
            let mut v = vec.clone();
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            aentries.push((key, awids.len() as u32, v.len() as u32));
            for (_, wid) in v {
                awids.push(wid);
            }
        }
        let mut abbr_sec = Vec::new();
        push_u32(&mut abbr_sec, aentries.len() as u32);
        push_u32(&mut abbr_sec, awids.len() as u32);
        push_u32(&mut abbr_sec, 0);
        push_u32(&mut abbr_sec, 0);
        for &(k, o, c) in &aentries {
            push_u32(&mut abbr_sec, k);
            push_u32(&mut abbr_sec, o);
            push_u32(&mut abbr_sec, c);
        }
        for &w in &awids {
            push_u32(&mut abbr_sec, w);
        }

        // 7. BIGR
        let mut bigr_sec = Vec::new();
        let mut bigr_cnt = 0u32;
        if !self.bigrams.is_empty() {
            let mut boffs: Vec<u32> = vec![0];
            let mut bents: Vec<u32> = Vec::new();
            for pw in 0..self.words.len() as u32 {
                if let Some(row) = self.bigrams.get(&pw) {
                    let mut r = row.clone();
                    r.sort();
                    for (nw, q6) in r {
                        bents.push((nw & 0xFFFFF) | (((q6 as u32) & 0xFFF) << 20));
                    }
                }
                boffs.push(bents.len() as u32);
            }
            bigr_cnt = bents.len() as u32;
            push_u32(&mut bigr_sec, self.words.len() as u32);
            push_u32(&mut bigr_sec, bigr_cnt);
            push_u32(&mut bigr_sec, 0);
            push_u32(&mut bigr_sec, 0);
            for &o in &boffs {
                push_u32(&mut bigr_sec, o);
            }
            for &e in &bents {
                push_u32(&mut bigr_sec, e);
            }
        } else {
            push_u32(&mut bigr_sec, 0);
            push_u32(&mut bigr_sec, 0);
            push_u32(&mut bigr_sec, 0);
            push_u32(&mut bigr_sec, 0);
        }

        // 8. CONV
        let mut s2t_c = self.s2t_chars.clone();
        s2t_c.sort();
        let mut t2s_c = self.t2s_chars.clone();
        t2s_c.sort();
        let mut s2t_p_in = self.s2t_phrases.clone();
        s2t_p_in.sort();
        let mut t2s_p_in = self.t2s_phrases.clone();
        t2s_p_in.sort();
        let mut cpool = Vec::new();
        let mut s2t_p: Vec<(u32, u32, u16, u16)> = Vec::new();
        let mut t2s_p: Vec<(u32, u32, u16, u16)> = Vec::new();
        let mut s2t_max = 0u32;
        let mut t2s_max = 0u32;
        for (k, v) in &s2t_p_in {
            s2t_max = s2t_max.max(k.len() as u32);
            let ko = cpool.len() as u32;
            cpool.extend_from_slice(k.as_bytes());
            let vo = cpool.len() as u32;
            cpool.extend_from_slice(v.as_bytes());
            s2t_p.push((ko, vo, k.len() as u16, v.len() as u16));
        }
        for (k, v) in &t2s_p_in {
            t2s_max = t2s_max.max(k.len() as u32);
            let ko = cpool.len() as u32;
            cpool.extend_from_slice(k.as_bytes());
            let vo = cpool.len() as u32;
            cpool.extend_from_slice(v.as_bytes());
            t2s_p.push((ko, vo, k.len() as u16, v.len() as u16));
        }
        let mut conv_sec = Vec::new();
        push_u32(&mut conv_sec, s2t_c.len() as u32);
        push_u32(&mut conv_sec, s2t_p.len() as u32);
        push_u32(&mut conv_sec, t2s_c.len() as u32);
        push_u32(&mut conv_sec, t2s_p.len() as u32);
        push_u32(&mut conv_sec, s2t_max);
        push_u32(&mut conv_sec, t2s_max);
        push_u32(&mut conv_sec, cpool.len() as u32);
        push_u32(&mut conv_sec, 0);
        for &(s, d) in &s2t_c {
            push_u32(&mut conv_sec, s as u32);
            push_u32(&mut conv_sec, d as u32);
        }
        for &(s, d) in &t2s_c {
            push_u32(&mut conv_sec, s as u32);
            push_u32(&mut conv_sec, d as u32);
        }
        for &(ko, vo, kl, vl) in &s2t_p {
            push_u32(&mut conv_sec, ko);
            push_u32(&mut conv_sec, vo);
            push_u16(&mut conv_sec, kl);
            push_u16(&mut conv_sec, vl);
        }
        for &(ko, vo, kl, vl) in &t2s_p {
            push_u32(&mut conv_sec, ko);
            push_u32(&mut conv_sec, vo);
            push_u16(&mut conv_sec, kl);
            push_u16(&mut conv_sec, vl);
        }
        conv_sec.extend_from_slice(&cpool);

        // 9. EMOJ
        let mut emoj_in = self.emojis.clone();
        emoj_in.sort();
        let mut epool = Vec::new();
        let mut eents: Vec<(u32, u32, u16, u16)> = Vec::new();
        for (k, v) in &emoj_in {
            let ko = epool.len() as u32;
            epool.extend_from_slice(k.as_bytes());
            let vo = epool.len() as u32;
            epool.extend_from_slice(v.as_bytes());
            eents.push((ko, vo, k.len() as u16, v.len() as u16));
        }
        let mut emoj_sec = Vec::new();
        push_u32(&mut emoj_sec, eents.len() as u32);
        push_u32(&mut emoj_sec, epool.len() as u32);
        push_u32(&mut emoj_sec, 0);
        push_u32(&mut emoj_sec, 0);
        for &(ko, vo, kl, vl) in &eents {
            push_u32(&mut emoj_sec, ko);
            push_u32(&mut emoj_sec, vo);
            push_u16(&mut emoj_sec, kl);
            push_u16(&mut emoj_sec, vl);
        }
        emoj_sec.extend_from_slice(&epool);

        // 10. LATN
        let mut lat_in = self.latins.clone();
        lat_in.sort_by(|a, b| a.0.cmp(&b.0).then(b.2.cmp(&a.2)));
        let mut lpool = Vec::new();
        let mut lents: Vec<(u32, u32, u16, u16, i16, u8)> = Vec::new();
        for (k, v, q8, kind) in &lat_in {
            let ko = lpool.len() as u32;
            lpool.extend_from_slice(k.as_bytes());
            let vo = lpool.len() as u32;
            lpool.extend_from_slice(v.as_bytes());
            lents.push((ko, vo, k.len() as u16, v.len() as u16, *q8, *kind));
        }
        let mut latn_sec = Vec::new();
        push_u32(&mut latn_sec, lents.len() as u32);
        push_u32(&mut latn_sec, lpool.len() as u32);
        push_u32(&mut latn_sec, 0);
        push_u32(&mut latn_sec, 0);
        for &(ko, vo, kl, vl, q8, kind) in &lents {
            push_u32(&mut latn_sec, ko);
            push_u32(&mut latn_sec, vo);
            push_u16(&mut latn_sec, kl);
            push_u16(&mut latn_sec, vl);
            push_i16(&mut latn_sec, q8);
            latn_sec.push(kind);
            latn_sec.push(0);
        }
        latn_sec.extend_from_slice(&lpool);

        let secs: Vec<(&[u8; 4], &Vec<u8>, u32)> = vec![
            (b"SYLB", &sylb, (self.syls.len() + 1) as u32),
            (b"CHAR", &char_sec, char_cps.len() as u32),
            (b"WORD", &word_sec, wmetas.len() as u32),
            (b"TRIE", &trie_sec, tnodes.len() as u32),
            (b"POST", &post_sec, all_posts.len() as u32),
            (b"ABBR", &abbr_sec, aentries.len() as u32),
            (b"BIGR", &bigr_sec, bigr_cnt),
            (
                b"CONV",
                &conv_sec,
                (s2t_c.len() + s2t_p.len() + t2s_c.len() + t2s_p.len()) as u32,
            ),
            (b"EMOJ", &emoj_sec, eents.len() as u32),
            (b"LATN", &latn_sec, lents.len() as u32),
        ];

        // ZhDictHeader = 24 bytes, SectionDesc = 16 bytes
        let hdr_size = 24usize;
        let body_start = (hdr_size + secs.len() * 16).div_ceil(8) * 8;
        let mut dir_buf = Vec::new();
        let mut payload = Vec::new();
        let mut cur_off = body_start as u32;
        for (tag, buf, count) in &secs {
            dir_buf.extend_from_slice(*tag);
            push_u32(&mut dir_buf, cur_off);
            push_u32(&mut dir_buf, buf.len() as u32);
            push_u32(&mut dir_buf, *count);
            payload.extend_from_slice(buf);
            align8(&mut payload);
            cur_off = (body_start + payload.len()) as u32;
        }
        while hdr_size + dir_buf.len() < body_start {
            dir_buf.push(0);
        }
        let mut after = dir_buf;
        after.extend_from_slice(&payload);

        let mut out = Vec::with_capacity(hdr_size + after.len());
        out.extend_from_slice(b"SBZH");
        push_u32(&mut out, 1); // version
        push_u32(&mut out, 0); // flags
        push_u32(&mut out, (hdr_size + after.len()) as u32);
        push_u32(&mut out, crc32(&after));
        push_u32(&mut out, secs.len() as u32);
        out.extend_from_slice(&after);
        out
    }
}

fn make_standard_test_dict() -> Vec<u8> {
    let mut b = MiniDictBuilder::new();
    b.add_char("你", &["ni"], -3.0);
    b.add_char("好", &["hao"], -3.2);
    b.add_char("我", &["wo"], -2.5);
    b.add_char("们", &["men"], -3.5);
    b.add_char("没", &["mei"], -3.8);
    b.add_char("中", &["zhong"], -3.0);
    b.add_char("国", &["guo"], -3.1);
    b.add_char("人", &["ren"], -2.9);
    b.add_char("的", &["de"], -2.0);
    b.add_char("大", &["da"], -3.1);
    b.add_char("家", &["jia"], -3.4);
    b.add_char("今", &["jin"], -4.0);
    b.add_char("天", &["tian"], -3.6);
    b.add_char("气", &["qi"], -4.1);
    b.add_char("很", &["hen"], -3.4);
    b.add_char("爱", &["ai"], -4.0);
    b.add_char("西", &["xi"], -4.2);
    b.add_char("安", &["an"], -4.3);
    b.add_char("先", &["xian"], -4.1);
    b.add_char("反", &["fan"], -4.2);
    b.add_char("感", &["gan"], -4.3);
    b.add_char("方", &["fang"], -4.0);
    b.add_char("案", &["an"], -4.4);
    b.add_char("个", &["ge"], -2.8);
    b.add_char("哥", &["ge"], -4.5);
    b.add_char("这", &["zhe"], -2.7);
    b.add_char("个", &["ge"], -2.8);
    b.add_char("知", &["zhi"], -3.8);
    b.add_char("道", &["dao"], -3.7);
    b.add_char("吃", &["chi"], -4.0);
    b.add_char("饭", &["fan"], -4.2);
    b.add_char("是", &["shi"], -2.4);
    b.add_char("四", &["si"], -3.8);
    b.add_char("南", &["nan"], -4.1);
    b.add_char("蓝", &["lan"], -4.4);
    b.add_char("湖", &["hu"], -4.5);
    b.add_char("福", &["fu"], -4.6);
    b.add_char("热", &["re"], -4.3);
    b.add_char("乐", &["le"], -4.2);
    b.add_char("心", &["xin"], -3.9);
    b.add_char("星", &["xing"], -4.1);
    b.add_char("陈", &["chen"], -4.4);
    b.add_char("成", &["cheng"], -3.6);
    b.add_char("简", &["jian"], -4.2);
    b.add_char("江", &["jiang"], -4.1);
    b.add_char("全", &["quan"], -3.8);
    b.add_char("广", &["guang"], -4.0);
    b.add_char("光", &["guang"], -4.1);
    b.add_char("王", &["wang"], -3.9);
    b.add_char("万", &["wan"], -4.0);
    b.add_char("软", &["ruan"], -4.5);
    b.add_char("件", &["jian"], -4.2);
    b.add_char("头", &["tou"], -4.1);
    b.add_char("发", &["fa"], -3.9);
    b.add_char("哈", &["ha"], -4.2);
    b.add_char("猫", &["mao"], -4.6);
    b.add_char("狗", &["gou"], -4.7);
    b.add_char("就", &["jiu"], -2.9);
    b.add_char("要", &["yao"], -3.1);
    b.add_char("号", &["hao"], -4.3);
    b.add_char("旅", &["lv"], -4.4);
    b.add_char("行", &["xing", "hang"], -3.8);
    b.add_char("女", &["nv"], -4.0);
    b.add_char("儿", &["er"], -4.1);
    b.add_char("略", &["lve"], -4.5);
    b.add_char("微", &["wei"], -4.3);
    b.add_char("虐", &["nve"], -5.0);
    b.add_char("待", &["dai"], -4.6);

    let w_ni_hao = b.add_word("你好", &["ni", "hao"], -3.2);
    let w_shi_jie = b.add_word("大家", &["da", "jia"], -3.8);
    b.add_word("我们", &["wo", "men"], -2.9);
    b.add_word("我没", &["wo", "mei"], -5.0);
    b.add_word("中国", &["zhong", "guo"], -3.0);
    b.add_word("中国人", &["zhong", "guo", "ren"], -4.2);
    b.add_word("今天", &["jin", "tian"], -3.4);
    b.add_word("天气", &["tian", "qi"], -3.9);
    b.add_word("很好", &["hen", "hao"], -3.6);
    b.add_word("西安", &["xi", "an"], -4.0);
    b.add_word("方案", &["fang", "an"], -3.9);
    b.add_word("反感", &["fan", "gan"], -4.4);
    b.add_word("这个", &["zhe", "ge"], -2.7);
    b.add_word("知道", &["zhi", "dao"], -3.3);
    b.add_word("吃饭", &["chi", "fan"], -3.8);
    b.add_word("湖南", &["hu", "nan"], -4.2);
    b.add_word("软件", &["ruan", "jian"], -4.0);
    b.add_word("头发", &["tou", "fa"], -4.3);
    b.add_word("哈哈", &["ha", "ha"], -3.9);
    b.add_word("旅行", &["lv", "xing"], -4.1);
    b.add_word("女儿", &["nv", "er"], -4.2);
    b.add_word("略微", &["lve", "wei"], -4.8);
    b.add_word("虐待", &["nve", "dai"], -5.0);
    b.add_word("你号", &["ni", "hao"], -7.0);
    b.add_word("我是中国人", &["wo", "shi", "zhong", "guo", "ren"], -5.2);
    b.add_word("猫狗就要", &["mao", "gou", "jiu", "yao"], -5.5);

    b.add_bigram(w_ni_hao, w_shi_jie, -2.0);

    b.add_s2t_char("爱", "愛");
    b.add_s2t_char("气", "氣");
    b.add_s2t_char("头", "頭");
    b.add_s2t_char("发", "發");
    b.add_s2t_char("软", "軟");
    b.add_s2t_char("国", "國");
    b.add_s2t_phrase("头发", "頭髮");
    b.add_s2t_phrase("软件", "軟體");
    b.add_t2s_char("愛", "爱");
    b.add_t2s_char("氣", "气");
    b.add_t2s_char("頭", "头");
    b.add_t2s_char("發", "发");
    b.add_t2s_char("軟", "软");
    b.add_t2s_char("國", "国");
    b.add_t2s_phrase("頭髮", "头发");
    b.add_t2s_phrase("軟體", "软件");

    b.add_emoji("哈哈", "😂\x1f🤣");
    b.add_emoji("爱", "❤️");
    b.add_latin("iphone", "iPhone", -2.5, 0);
    b.add_latin("wifi", "Wi-Fi", -2.8, 0);
    b.add_latin("txu", "T恤", -3.0, 1);

    b.build()
}

// ============================================================================
// 1. Settings round-trip
// ============================================================================

#[test]
fn settings_fuzzy_and_page_size_round_trip() {
    let mut s = Settings::default();
    assert_eq!(s.fuzzy_pinyin, 0);
    assert_eq!(s.page_size, 6);

    s.fuzzy_pinyin = fuzzy::Z_ZH | fuzzy::L_N | fuzzy::AN_ANG;
    s.page_size = 9;
    let enc = s.serialize();
    let dec = Settings::parse(&enc);
    assert_eq!(dec.fuzzy_pinyin, s.fuzzy_pinyin);
    assert_eq!(dec.page_size, 9);

    let mut invalid = s;
    invalid.fuzzy_pinyin = 0xFFFF;
    invalid.page_size = 99;
    let dec_inv = Settings::parse(&invalid.serialize());
    assert_eq!(dec_inv.fuzzy_pinyin, fuzzy::ALL);
    assert_eq!(dec_inv.page_size, 99);
}

// ============================================================================
// 2. PinyinDict: checksum, offset mmap, lookups, OpenCC UTF-8 safety
// ============================================================================

#[test]
fn dict_checksum_offset_mmap_and_lookup() {
    let tmp = TempDir::new("dict");
    let bytes = make_standard_test_dict();

    // Load from memory buffer
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(bytes.clone()));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert!(dict.syllable_count() > 200);
    assert!(dict.word_count() >= 20);

    // Load from file at non-page-aligned offset (73 bytes) and APK-style offset (4100 = 4096 + 4)
    for pad in [73usize, 4100usize] {
        let fpath = write_dict_file(&tmp.path, &bytes, pad);
        let mut file_dict = PinyinDict::new();
        assert!(file_dict.open_file(&fpath, pad as i64, bytes.len() as i64));
        assert!(file_dict.valid());
        assert!(file_dict.verify_checksum());
        assert_eq!(file_dict.word_count(), dict.word_count());
    }

    // Corrupt a payload byte -> verify_checksum must detect it
    let mut corrupt = bytes.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xFF;
    let mut bad = PinyinDict::new();
    assert!(bad.open_buffer(corrupt));
    assert!(!bad.verify_checksum());

    // Corrupt magic -> open_buffer rejects
    let mut bad_magic = bytes;
    bad_magic[0] = b'X';
    let mut bad2 = PinyinDict::new();
    assert!(!bad2.open_buffer(bad_magic));
    assert!(!bad2.valid());

    // Lookups
    let ni = dict.find_syllable("ni");
    let hao = dict.find_syllable("hao");
    assert_ne!(ni, 0);
    assert_ne!(hao, 0);
    let n1 = dict.trie_step(0, ni).unwrap();
    let n2 = dict.trie_step(n1, hao).unwrap();
    let posts = dict.postings_for(n2);
    assert!(!posts.is_empty());
    let texts: Vec<String> = posts.iter().map(|&p| dict.word_text(p & 0xFFFFF)).collect();
    assert!(texts.iter().any(|t| t == "你好"));

    // Char readings
    let xing_r = dict.char_readings('行');
    assert!(xing_r.iter().any(|s| s == "xing"));
    assert!(xing_r.iter().any(|s| s == "hang"));

    // OpenCC phrase > char priority + mixed ASCII/CJK >48 bytes UTF-8 safety
    assert_eq!(dict.to_traditional("软件头发爱"), "軟體頭髮愛");
    assert_eq!(dict.to_simplified("軟體頭髮愛"), "软件头发爱");

    // Mixed ASCII/CJK/emoji >48 bytes (verifies UTF-8 safe char_indices() — zero byte-slice panics!)
    let mixed = "Hello 软件 1234567890 头发 🌍🚀 café 爱 中国 软件工程师 1234567890 头发!";
    assert!(mixed.len() > 48);
    let trad_mixed = dict.to_traditional(mixed);
    assert_eq!(
        trad_mixed,
        "Hello 軟體 1234567890 頭髮 🌍🚀 café 愛 中國 軟體工程师 1234567890 頭髮!"
    );
    assert_eq!(dict.to_simplified(&trad_mixed), mixed);

    // Emoji & Latin
    let em = dict.lookup_emoji("哈哈");
    assert_eq!(em, vec!["😂", "🤣"]);
    let lat = dict.lookup_latin("iphone");
    assert_eq!(lat.len(), 1);
    assert_eq!(lat[0].text, "iPhone");
}

// ============================================================================
// 3. PinyinLattice: full, abbr, partial, apostrophe, fuzzy, typos, transpose
// ============================================================================

#[test]
fn decoder_full_pinyin_abbr_partial_apostrophe_ge_split_and_long_coverage() {
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);
    let mut lat = PinyinLattice::new();
    lat.init(dict, false);

    // Exact multi-char
    let c = lat.decode("nihao", None, 10, false, u32::MAX);
    assert!(!c.is_empty());
    assert_eq!(c[0].text, "你好");
    assert_eq!(c[0].preedit, "ni hao");

    // Abbreviation
    let wm = lat.decode("wm", None, 10, false, u32::MAX);
    assert!(wm.iter().any(|x| x.text == "我们"));

    // Partial pinyin
    let nh = lat.decode("nih", None, 10, false, u32::MAX);
    assert!(nh.iter().any(|x| x.text == "你好"));

    // Apostrophe forces syllable boundary: xi'an -> 西安 (not 先)
    let xa = lat.decode("xi'an", None, 10, false, u32::MAX);
    assert!(!xa.is_empty());
    assert_eq!(xa[0].text, "西安");

    // Ge-split disambiguation: fangan -> 方案 or 反感
    let fg = lat.decode("fangan", None, 10, false, u32::MAX);
    assert!(fg.iter().any(|x| x.text == "方案"));
    assert!(fg.iter().any(|x| x.text == "反感"));

    // ü aliases: lv/nv/lue/nue
    assert_eq!(
        lat.decode("lvxing", None, 6, false, u32::MAX)[0].text,
        "旅行"
    );
    assert_eq!(lat.decode("nver", None, 6, false, u32::MAX)[0].text, "女儿");
    assert_eq!(
        lat.decode("luewei", None, 6, false, u32::MAX)[0].text,
        "略微"
    );
    assert_eq!(
        lat.decode("nuedai", None, 6, false, u32::MAX)[0].text,
        "虐待"
    );

    // Multi-word sentence
    let long = lat.decode("jintiantianqihenhao", None, 10, false, u32::MAX);
    assert!(!long.is_empty());
    assert_eq!(long[0].text, "今天天气很好");
    assert_eq!(long[0].raw_end, "jintiantianqihenhao".len());

    // Long 5-char word
    let zgr = lat.decode("woshizhongguoren", None, 10, false, u32::MAX);
    assert_eq!(zgr[0].text, "我是中国人");
}

#[test]
fn decoder_all_twelve_symmetric_fuzzy_pairs() {
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);
    let mut lat = PinyinLattice::new();
    lat.init(dict, false);

    let cases: &[(u16, &str, &str)] = &[
        (fuzzy::Z_ZH, "zidao", "知道"),
        (fuzzy::C_CH, "cifan", "吃饭"),
        (fuzzy::S_SH, "si", "是"),
        (fuzzy::L_N, "lan", "南"),
        (fuzzy::F_H, "funan", "湖南"),
        (fuzzy::R_L, "le", "热"),
        (fuzzy::AN_ANG, "fang", "反"),
        (fuzzy::EN_ENG, "chen", "成"),
        (fuzzy::IN_ING, "xin", "星"),
        (fuzzy::IAN_IANG, "jian", "江"),
        (fuzzy::UAN_UANG, "guang", "光"),
        (fuzzy::K_G, "ke", "个"),
    ];
    for &(mask, input, want) in cases {
        lat.set_fuzzy_mask(mask);
        let res = lat.decode(input, None, 20, false, u32::MAX);
        assert!(
            res.iter().any(|c| c.text == want),
            "fuzzy mask {mask:#x} input '{input}' missed '{want}'"
        );
    }
}

#[test]
fn decoder_pass2_typo_slips_and_corrections() {
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);
    let mut lat = PinyinLattice::new();
    lat.init(dict, false);

    // Adjacent-key slip: "nihap" -> "你好" ('p' is next to 'o')
    let corr = lat.decode_corrections("nihap", 6);
    assert!(
        corr.iter().any(|c| c.text == "你好"),
        "expected 你好 in corrections for nihap, got {:?}",
        corr.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

#[test]
fn decoder_transposed_pinyin_pass2_full_words_aligned_prefixes_and_learning() {
    let mut b = MiniDictBuilder::new();
    b.add_char("黄", &["huang"], -4.5);
    b.add_char("焖", &["men"], -6.5);
    b.add_char("门", &["men"], -4.2);
    b.add_char("鸡", &["ji"], -4.8);
    b.add_char("画", &["hua"], -4.4);
    b.add_char("面", &["mian"], -4.3);
    b.add_word("黄焖鸡", &["huang", "men", "ji"], -5.8);
    b.add_word("黄门", &["huang", "men"], -6.2);

    let bytes = b.build();
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(bytes));
    let dict = Arc::new(dict);
    let mut lat = PinyinLattice::new();
    lat.init(dict, false);

    // Transposed "huagnmen" -> "huang men"
    let corr = lat.decode_corrections("huagnmen", 6);
    assert!(
        corr.iter().any(|c| c.text == "黄门"),
        "expected 黄门 in corrections for huagnmen"
    );
    let dec = lat.decode("huagnmen", None, 12, false, u32::MAX);
    assert!(dec.iter().any(|c| c.text == "黄门"));
}

// ============================================================================
// 4. PinyinEngine: partial picks, preedit, backspace, paging, modes, clock
// ============================================================================

#[test]
fn engine_partial_picks_preedit_backspace_and_paging() {
    let tmp = TempDir::new("eng1");
    let dict_path = write_dict_file(&tmp.path, &make_standard_test_dict(), 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    assert!(eng.available());
    let s = Settings {
        page_size: 2,
        ..Settings::default()
    };
    eng.apply_settings(&s, true);

    type_str(&mut *eng, "zhongguoren");
    assert!(eng.composing());
    assert_eq!(eng.input(), "zhongguoren");
    let p = eng.preedit();
    assert_eq!(p.text(), "zhong guo ren");

    // Page walk
    let pg0 = eng.page();
    assert_eq!(pg0.items.len(), 2);
    assert!(pg0.has_next);
    assert!(!pg0.has_prev);
    eng.change_page(true);
    let pg1 = eng.page();
    assert!(pg1.has_prev);
    assert!(!pg1.items.is_empty());
    eng.change_page(false);

    // Partial pick: pick "中国", then pick "人"
    let cands = eng.candidates(20);
    let zg_idx = cands.iter().position(|c| c.text == "中国").unwrap();
    eng.select_at(zg_idx as i32);
    assert!(eng.composing());
    assert_eq!(eng.active_input(), "ren");
    let p2 = eng.preedit();
    assert_eq!(p2.segments[0].text, "中国");
    assert!(!p2.segments[0].highlight);

    // Backspace unlocks partial pick
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "zhongguoren");

    // Re-pick "中国" then finish with Space
    let cands2 = eng.candidates(20);
    let zg_idx2 = cands2.iter().position(|c| c.text == "中国").unwrap();
    eng.select_at(zg_idx2 as i32);
    assert!(eng.key(&Key::press(b' ' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "中国人");
}

#[test]
fn engine_modes_traditional_emoji_punctuation_and_date_time() {
    let _env_guard = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new("eng2");
    let dict_path = write_dict_file(&tmp.path, &make_standard_test_dict(), 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    assert!(eng.available());

    assert!(eng.shift_tap_switches(keysym::SHIFT_L));
    assert!(!eng.shift_tap_switches(keysym::SHIFT_R));

    type_str(&mut *eng, "nihao");
    eng.set_latin(true);
    assert!(eng.latin());
    assert_eq!(eng.take_commit(), "nihao");
    assert!(!eng.key(&Key::press(b'a' as u32, 0)));

    // Deterministic Caps Lock sync
    eng.key(&Key::press(keysym::CAPS_LOCK, 0));
    assert!(eng.latin());
    eng.key(&Key::press(keysym::CAPS_LOCK, modifier::LOCK));
    assert!(eng.latin());
    eng.set_latin(false);
    eng.key(&Key::press(keysym::CAPS_LOCK, 0));
    assert!(eng.latin());
    eng.key(&Key::press(keysym::CAPS_LOCK, modifier::LOCK));
    assert!(!eng.latin());
    eng.key(&Key::press(keysym::CAPS_LOCK, modifier::LOCK));
    assert!(!eng.latin());

    type_str(&mut *eng, "ni");
    assert!(!eng.key(&Key::press(b'A' as u32, modifier::LOCK)));
    assert_eq!(eng.take_commit(), "ni");
    assert!(!eng.key(&Key::press(b',' as u32, modifier::LOCK)));
    assert!(eng.take_commit().is_empty());

    eng.key(&Key::press(keysym::CAPS_LOCK, modifier::CTRL));
    eng.key(&Key::press(keysym::CAPS_LOCK, modifier::ALT));
    assert!(!eng.latin());

    // Password & Plain pass through
    eng.set_field(Field::Password);
    assert!(!eng.key(&Key::press(b'a' as u32, 0)));
    eng.set_field(Field::Plain);
    assert!(!eng.key(&Key::press(b'a' as u32, 0)));
    eng.set_field(Field::Text);

    // Traditional toggle
    eng.set_alternate(true);
    assert!(eng.alternate());
    let cands = eng.try_typing("ruanjian", 4, Field::Text);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "軟體");
    eng.set_alternate(false);

    // Emoji on vs off
    let mut s = Settings {
        emoji: Some(true),
        ..Settings::default()
    };
    eng.apply_settings(&s, true);
    let cands = eng.try_typing("haha", 6, Field::Text);
    assert!(cands.iter().any(|c| c.text == "😂"));
    s.emoji = Some(false);
    eng.apply_settings(&s, true);
    let cands = eng.try_typing("haha", 6, Field::Text);
    assert!(!cands.iter().any(|c| c.text == "😂"));

    // Punctuation + paired quotes + digit separators
    type_str(&mut *eng, "nihao");
    assert!(eng.key(&Key::press(b',' as u32, 0)));
    assert_eq!(eng.take_commit(), "你好，");

    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“”");

    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), "。");

    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    eng.set_context("你", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");
    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    eng.reset_digit_separator();
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), "。");

    // Deterministic fixed clock: UTC 1735689600 = 2025-01-01T00:00:00Z (Wednesday)
    let prev = std::env::var("SEBTYPE_PINYIN_FIXED_TIME").ok();
    std::env::set_var("SEBTYPE_PINYIN_FIXED_TIME", "1735689600");
    let fixed_checks = [
        ("rq", "2025-01-01"),
        ("sj", "00:00"),
        ("xq", "星期三"),
        ("dt", "2025-01-01 00:00:00"),
        ("ts", "1735689600"),
        ("rqzh", "二〇二五年一月一日"),
        ("rqen", "January 1st, 2025"),
    ];
    for (trigger, expected) in fixed_checks {
        let list = eng.try_typing(trigger, 8, Field::Text);
        assert!(
            list.iter().any(|c| c.text == expected),
            "fixed-clock trigger {trigger} missed {expected}: {:?}",
            list.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }
    if let Some(p) = prev {
        std::env::set_var("SEBTYPE_PINYIN_FIXED_TIME", p);
    } else {
        std::env::remove_var("SEBTYPE_PINYIN_FIXED_TIME");
    }

    // Live clock triggers return non-empty formatted entries
    for trigger in ["rq", "sj", "xq", "dt", "ts", "rqzh", "rqen"] {
        let list = eng.try_typing(trigger, 8, Field::Text);
        assert!(!list.is_empty(), "live clock trigger {trigger} empty");
    }

    // trim() keeps engine working cleanly
    eng.trim();
    assert_eq!(eng.try_typing("nihao", 4, Field::Text)[0].text, "你好");
}

// ============================================================================
// 5. UserStore: learn, abbrev, incognito, delete, forget, CRDT sync, hardening
// ============================================================================

#[test]
fn store_learn_abbrev_incognito_delete_forget_and_crdt_sync() {
    let tmp = TempDir::new("store");
    let dict_path = write_dict_file(&tmp.path, &make_standard_test_dict(), 0);
    let user_dir = tmp.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "# My words\nsebword\tqqzz\t5000\n",
    )
    .unwrap();
    fs::write(
        user_dir.join("zh_user_words.tsv"),
        "你好国\tni hao guo\t200\n",
    )
    .unwrap();

    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: user_dir.to_string_lossy().into_owned(),
        touch: false,
    });
    assert!(eng.available());

    let cands = eng.try_typing("qqzz", 5, Field::Text);
    assert_eq!(cands[0].text, "sebword");
    assert!(cands[0].learned);

    eng.learn("w m", "我没");
    let cands = eng.try_typing("wm", 5, Field::Text);
    assert_eq!(cands[0].text, "我没");
    assert!(cands[0].learned);
    let cands = eng.try_typing("womei", 5, Field::Text);
    assert_eq!(cands[0].text, "我没");
    assert!(cands[0].learned);

    // Incognito
    let s = Settings::default();
    eng.apply_settings(&s, false);
    assert_eq!(eng.try_typing("wm", 5, Field::Text)[0].text, "我没");
    eng.learn("ni hao", "你号");
    assert_eq!(eng.try_typing("nihao", 5, Field::Text)[0].text, "你好");

    // Re-enable learning & Ctrl+Delete tombstone
    eng.apply_settings(&s, true);
    type_str(&mut *eng, "wm");
    let before = eng.candidates(5);
    assert_eq!(before[0].text, "我没");
    assert!(before[0].learned);
    assert!(eng.key(&Key::press(keysym::DELETE, modifier::CTRL)));
    let after = eng.candidates(5);
    assert_eq!(after[0].text, "我们");
    eng.clear();

    eng.save();
    eng.reload();
    assert_eq!(eng.try_typing("wm", 5, Field::Text)[0].text, "我们");

    eng.learn("mao gou ji ya", "猫狗就要");
    let cands = eng.try_typing("maogoujiya", 5, Field::Text);
    assert_eq!(cands[0].text, "猫狗就要");
    assert!(cands[0].learned);

    eng.forget();
    assert!(eng.forget_error().is_empty());
    let cands = eng.try_typing("maogoujiya", 5, Field::Text);
    assert!(cands.is_empty() || !cands[0].learned);
    // My words survive forget
    let cands = eng.try_typing("qqzz", 5, Field::Text);
    assert_eq!(cands[0].text, "sebword");
    assert!(cands[0].learned);
}

#[test]
fn store_crdt_sync_merge_and_forget_watermark() {
    let tmp = TempDir::new("sync");
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);

    let user_dir = tmp.path.join("user");
    let dev_a = user_dir.join("sync/device-a");
    let dev_b = user_dir.join("sync/device-b");
    let dev_f = user_dir.join("sync/device-future");
    fs::create_dir_all(&dev_a).unwrap();
    fs::create_dir_all(&dev_b).unwrap();
    fs::create_dir_all(&dev_f).unwrap();

    fs::write(
        dev_a.join("zh_learned.txt"),
        "# SebType zh_learned 1\nwo mei\t我没\t2\t1764990000\t0\n",
    )
    .unwrap();
    fs::write(
        dev_f.join("zh_learned.txt"),
        "# SebType zh_learned 1\nni hao\t未来\t5\t1999999999\t0\n",
    )
    .unwrap();
    fs::write(
        dev_b.join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nwo mei \t我没\tc=3 d=0.5 t=1764995000\nni hao \t已删\tc=-1 d=0.1 t=1764995000\n",
    )
    .unwrap();

    let fake_now = Arc::new(Mutex::new(1765000000i64));
    let clk = fake_now.clone();
    let mut store = UserStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        Some(dict),
        Some(Arc::new(move || *clk.lock().unwrap())),
    );

    let matches = store.lookup_exact("wo mei");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].text, "我没");
    assert_eq!(matches[0].commits, 5);
    assert_eq!(matches[0].last_time, 1764995000);
    assert!(store.lookup_exact("ni hao").is_empty());

    store.forget();
    assert!(store.lookup_exact("wo mei").is_empty());
    store.reload();
    assert!(store.lookup_exact("wo mei").is_empty());

    fs::write(
        dev_a.join("zh_learned.txt"),
        "# SebType zh_learned 1\nwo mei\t我没\t1\t1765000100\t0\n",
    )
    .unwrap();
    *fake_now.lock().unwrap() = 1765000200;
    store.reload();
    let matches = store.lookup_exact("wo mei");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].commits, 1);
}

#[test]
fn store_hardening_truncated_wal_invalid_utf8_i64_max_forgotten_read_error_and_strict_tsv() {
    let tmp = TempDir::new("store-hardening");
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);

    // 1. Reject extra TSV columns (6 columns) and leading '+'
    let parsed = UserStore::parse_learned_tsv(
        "# SebType zh_learned 1\n\
         wo mei\t我没\t2\t1765000000\t0\textra\n\
         wo men\t我们\t+2\t1765000000\t0\n\
         ni hao\t你好\t3\t+1765000000\t0\n\
         da jia\t大家\t4\t1765000000\t0\n",
    );
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].text, "大家");

    // 2. Truncated WAL & invalid UTF-8 row never erase valid learned rows
    let user_dir = tmp.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    let mut wal_bytes = Vec::new();
    wal_bytes.extend_from_slice(b"wo mei\t\xe6\x88\x91\xe6\xb2\xa1\t2\t1765000000\t0\n");
    // Corrupt non-UTF8 row
    wal_bytes.extend_from_slice(b"bad\t\xff\xfe\x80\t1\t1765000000\t0\n");
    // Truncated trailing row without newline
    wal_bytes.extend_from_slice(b"ni hao\t\xe4\xbd\xa0\xe5\xa5\xbd\t1\t1765");
    fs::write(user_dir.join("zh_learned.wal"), &wal_bytes).unwrap();

    let fake_now = Arc::new(Mutex::new(1765000010i64));
    let clk = fake_now.clone();
    let mut store = UserStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        Some(dict.clone()),
        Some(Arc::new(move || *clk.lock().unwrap())),
    );
    let m = store.lookup_exact("wo mei");
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].text, "我没");

    // 3. Truncated WAL without trailing '\n': reload -> learn -> reload (no save) must NOT glue
    //    the newly learned word onto the truncated line.
    {
        let tmp_wal = TempDir::new("store-wal-nl");
        let uw = tmp_wal.path.join("user");
        fs::create_dir_all(&uw).unwrap();
        let mut s_wal = UserStore::new();
        s_wal.init(
            uw.to_string_lossy().into_owned(),
            Some(dict.clone()),
            Some(Arc::new(|| 1765000010)),
        );
        // Simulate a crashed mid-line WAL write without trailing '\n'
        fs::write(
            uw.join("zh_learned.wal"),
            b"wo mei\t\xe6\x88\x91\xe6\xb2\xa1\t2\t1765000000\t0\ntruncated\t\xe4\xbd\xa0",
        )
        .unwrap();
        // Learn directly without compacting first, then reload without calling save()
        s_wal.learn("ni hao", "你号", true);
        s_wal.reload();
        let m_wm = s_wal.lookup_exact("wo mei");
        assert_eq!(m_wm.len(), 1);
        assert_eq!(m_wm[0].text, "我没");
        let m_nh = s_wal.lookup_exact("ni hao");
        assert_eq!(m_nh.len(), 1);
        assert_eq!(m_nh[0].text, "你号");
    }

    // 4. Two-instance concurrent learn: saving instance A must merge instance B's WAL/TSV additions
    //    under the profile lock instead of silently dropping them, while preserving local deletions.
    {
        let tmp_conc = TempDir::new("store-concurrent");
        let uc = tmp_conc.path.join("user");
        fs::create_dir_all(&uc).unwrap();
        let t_now = Arc::new(Mutex::new(1765000100i64));
        let clk_a = t_now.clone();
        let clk_b = t_now.clone();

        let mut store_a = UserStore::new();
        store_a.init(
            uc.to_string_lossy().into_owned(),
            Some(dict.clone()),
            Some(Arc::new(move || *clk_a.lock().unwrap())),
        );
        let mut store_b = UserStore::new();
        store_b.init(
            uc.to_string_lossy().into_owned(),
            Some(dict.clone()),
            Some(Arc::new(move || *clk_b.lock().unwrap())),
        );

        store_a.learn("wo mei", "我没", true);
        *t_now.lock().unwrap() += 1;
        store_b.learn("ni hao", "你号", true);
        // Instance A compacts/saves without having reloaded B's WAL yet -> B's word MUST survive!
        store_a.save();

        let mut store_c = UserStore::new();
        store_c.init(
            uc.to_string_lossy().into_owned(),
            Some(dict.clone()),
            Some(Arc::new(|| 1765000200)),
        );
        assert_eq!(store_c.lookup_exact("wo mei").len(), 1);
        assert_eq!(store_c.lookup_exact("wo mei")[0].text, "我没");
        assert_eq!(store_c.lookup_exact("ni hao").len(), 1);
        assert_eq!(store_c.lookup_exact("ni hao")[0].text, "你号");
    }

    // 5. Poisoned i64::MAX timestamp in .forgotten is sanitized against future-skew limit so it
    //    cannot permanently suppress subsequent learning after reload.
    fs::write(
        user_dir.join("zh_learned.forgotten"),
        format!("{}\nphone\t{}\n", i64::MAX, i64::MAX),
    )
    .unwrap();
    store.reload();
    store.learn("ni hao", "你号", true);
    store.reload();
    let learned_after_poison = store.lookup_exact("ni hao");
    assert_eq!(learned_after_poison.len(), 1);
    assert_eq!(learned_after_poison[0].text, "你号");
    store.remove_learned("ni hao", "你号");
    store.forget();
    assert!(store.forget_error().is_empty());

    // 6. .forgotten read error preserves in-memory watermarks instead of wiping them, AND forget()
    //    bails out before deleting local TSV/WAL files when reading .forgotten fails.
    let tmp2 = TempDir::new("store-forg-err");
    let u2 = tmp2.path.join("user");
    fs::create_dir_all(&u2).unwrap();
    let dev = u2.join("sync/dev1");
    fs::create_dir_all(&dev).unwrap();
    fs::write(
        dev.join("zh_learned.txt"),
        "# SebType zh_learned 1\nwo mei\t我没\t1\t1765000000\t0\n",
    )
    .unwrap();
    let mut s2 = UserStore::new();
    s2.init(
        u2.to_string_lossy().into_owned(),
        Some(dict.clone()),
        Some(Arc::new(|| 1765000100)),
    );
    assert_eq!(s2.lookup_exact("wo mei").len(), 1);
    s2.forget();
    assert!(s2.lookup_exact("wo mei").is_empty());

    // Learn a new entry so zh_learned.tsv exists on disk, then break zh_learned.forgotten with EISDIR
    s2.learn("ni hao", "你号", true);
    s2.save();
    assert!(u2.join("zh_learned.tsv").exists());
    let forg_path = u2.join("zh_learned.forgotten");
    let _ = fs::remove_file(&forg_path);
    fs::create_dir_all(&forg_path).unwrap();
    s2.reload();
    // In-memory watermark MUST be preserved on read error, so dev1's old pick is NOT resurrected!
    assert!(s2.lookup_exact("wo mei").is_empty());
    // Calling forget() while .forgotten cannot be read must report an error and NOT delete zh_learned.tsv!
    s2.forget();
    assert!(!s2.forget_error().is_empty());
    assert!(u2.join("zh_learned.tsv").exists());

    // 7. Non-ASCII inputs to PinyinLattice public APIs return empty without panicking on UTF-8 boundaries.
    let mut lat = PinyinLattice::new();
    lat.init(dict, false);
    assert!(lat.decode("ni好", None, 10, false, u32::MAX).is_empty());
    assert!(lat.decode_corrections("ni好", 10).is_empty());
    let nk = lat.decode_nine_key("64好", &[], None, 10, false, u32::MAX);
    assert!(nk.candidates.is_empty());
    assert!(nk.sidebar.is_empty());
}

// ============================================================================
// 6. Regressions: malformed dict, fuzzy-only, clock backwards, consecutive forgets, round2
// ============================================================================

#[test]
fn regression_malformed_dict_overflow_and_bad_syl_len_rejected() {
    let mut bytes = make_standard_test_dict();
    let section_count = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    for i in 0..section_count {
        let base = 24 + i * 16;
        if &bytes[base..base + 4] == b"BIGR" {
            let off = u32::from_le_bytes(bytes[base + 4..base + 8].try_into().unwrap()) as usize;
            bytes[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            break;
        }
    }
    let mut bad_bigr = PinyinDict::new();
    assert!(!bad_bigr.open_buffer(bytes));
    assert!(!bad_bigr.valid());

    let mut bad_syl_bytes = make_standard_test_dict();
    for i in 0..section_count {
        let base = 24 + i * 16;
        if &bad_syl_bytes[base..base + 4] == b"SYLB" {
            let off =
                u32::from_le_bytes(bad_syl_bytes[base + 4..base + 8].try_into().unwrap()) as usize;
            // SylEntry[1] starts at off + 12, len is at +8
            bad_syl_bytes[off + 12 + 8] = 99;
            break;
        }
    }
    let mut bad_syl = PinyinDict::new();
    assert!(!bad_syl.open_buffer(bad_syl_bytes));
    assert!(!bad_syl.valid());
    let _ = std::mem::size_of::<SylEntry>();
}

#[test]
fn regression_fuzzy_only_spellings_exact_priority_multi_syl_paging_and_long_inputs() {
    let mut b = MiniDictBuilder::new();
    b.add_char("听", &["ting"], -3.5);
    b.add_char("话", &["hua"], -3.6);
    b.add_char("你", &["ni"], -3.0);
    b.add_char("好", &["hao"], -3.2);
    b.add_char("利", &["li"], -3.0);
    b.add_char("我", &["wo"], -2.5);
    b.add_char("是", &["shi"], -2.6);
    b.add_char("中", &["zhong"], -3.0);
    b.add_char("国", &["guo"], -3.1);
    b.add_char("人", &["ren"], -2.9);
    b.add_char("啊", &["a"], -3.5);
    b.add_char("哈", &["ha"], -4.0);
    b.add_word("听话", &["ting", "hua"], -3.8);
    b.add_word("你好", &["ni", "hao"], -4.0);
    b.add_word("利好", &["li", "hao"], -3.5);
    b.add_word("哈哈", &["ha", "ha"], -4.0);
    b.add_emoji("哈哈", "😂\x1f🤣");

    let homophones = [
        "你哈", "利哈", "听哈", "话哈", "好哈", "我哈", "是哈", "中哈", "国哈", "人哈",
    ];
    for (i, &h) in homophones.iter().enumerate() {
        b.add_word_opt(h, &["ni", "ha"], -5.0 - (i as f32) * 0.1, false);
    }

    let tmp = TempDir::new("regress");
    let bytes = b.build();
    let dict_path = write_dict_file(&tmp.path, &bytes, 4096);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 4096,
        dict_length: bytes.len() as i64,
        user_dir: tmp.str(),
        touch: false,
    });
    assert!(eng.available());

    let mut s = Settings {
        fuzzy_pinyin: fuzzy::IN_ING | fuzzy::L_N,
        ..Settings::default()
    };
    eng.apply_settings(&s, true);
    assert_eq!(eng.try_typing("tinhua", 8, Field::Text)[0].text, "听话");
    assert_eq!(eng.try_typing("nihao", 8, Field::Text)[0].text, "你好");

    let cands = eng.try_typing("niha", 20, Field::Text);
    let found = homophones
        .iter()
        .filter(|&&h| cands.iter().any(|c| c.text == h))
        .count();
    assert_eq!(found, 10);

    eng.learn("wo shi zhong guo ren ni hao", "我是中国人你好");
    let cands = eng.try_typing("woshizhongguorennihao", 5, Field::Text);
    assert_eq!(cands[0].text, "我是中国人你好");
    assert!(cands[0].learned);

    let long_str = "v".repeat(260);
    let cands = eng.try_typing(&long_str, 4, Field::Text);
    assert_eq!(cands[0].text.len(), 260);

    s.emoji = Some(true);
    eng.apply_settings(&s, true);
    type_str(&mut *eng, "haha");
    assert!(eng.candidates(6).iter().any(|c| c.text == "😂"));
    s.emoji = Some(false);
    eng.apply_settings(&s, true);
    assert!(!eng.candidates(6).iter().any(|c| c.text == "😂"));

    eng.clear();
    type_str(&mut *eng, "nihao");
    assert_eq!(eng.preedit().cursor, 0);
    eng.key(&Key::press(keysym::LEFT, 0));
    assert!(eng.preedit().cursor > 0);
}

#[test]
fn regression_clock_step_backwards_late_device_forget_and_huge_commits() {
    let tmp = TempDir::new("store-regress");
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);
    let user_dir = tmp.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_user_words.tsv"),
        "西安\txi'an\t500\n你好\tnihao\t500\n",
    )
    .unwrap();

    let fake_now = Arc::new(Mutex::new(1765000000i64));
    let clk = fake_now.clone();
    let mut store = UserStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        Some(dict),
        Some(Arc::new(move || *clk.lock().unwrap())),
    );
    assert!(!store.lookup_exact("xi an").is_empty());
    assert!(!store.lookup_exact("ni hao").is_empty());

    store.learn("wo mei", "我没", true);
    store.save();
    *fake_now.lock().unwrap() -= 10;
    assert!(store.remove_learned("wo mei", "我没"));
    store.reload();
    assert!(store.lookup_exact("wo mei").is_empty());

    let huge = UserStore::parse_learned_tsv(
        "# SebType zh_learned 1\nwo mei\t我没\t4294967295\t1765000000\t0\n",
    );
    assert_eq!(huge.len(), 1);
    assert!(huge[0].commits > 0);

    *fake_now.lock().unwrap() = 1765001000;
    store.forget();
    store.learn("ni hao", "你号", true);
    assert!(!store.lookup_exact("ni hao").is_empty());

    let late_dev = user_dir.join("sync/brand-new-device");
    fs::create_dir_all(&late_dev).unwrap();
    fs::write(
        late_dev.join("zh_learned.txt"),
        "# SebType zh_learned 1\nwo mei\t我没\t3\t1765000500\t0\n",
    )
    .unwrap();
    store.reload();
    assert!(store.lookup_exact("wo mei").is_empty());
}

#[test]
fn store_consecutive_forgets_preserve_external_future_watermarks() {
    let tmp = TempDir::new("store-forget-wm");
    let user_dir = tmp.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    let fake_now = Arc::new(Mutex::new(1765001000i64));
    let clk = fake_now.clone();

    let mut store = UserStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        None,
        Some(Arc::new(move || *clk.lock().unwrap())),
    );
    store.forget();
    assert!(store.forget_error().is_empty());

    let future_phone_ts = 1765001000i64 + 3600;
    fs::write(
        user_dir.join("zh_learned.forgotten"),
        format!("1765001000\nphone-future\t{future_phone_ts}\n"),
    )
    .unwrap();

    *fake_now.lock().unwrap() += 10;
    store.forget();
    assert!(store.forget_error().is_empty());

    let persisted = UserStore::parse_forgotten(
        &fs::read_to_string(user_dir.join("zh_learned.forgotten")).unwrap(),
    );
    assert_eq!(persisted.here, 1765001010);
    assert_eq!(
        persisted.devices.get("phone-future"),
        Some(&future_phone_ts)
    );

    let dev_dir = user_dir.join("sync/phone-future");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::write(
        dev_dir.join("zh_learned.txt"),
        format!("# SebType zh_learned 1\nwo mei\t我没\t3\t{future_phone_ts}\t0\n"),
    )
    .unwrap();
    store.reload();
    assert!(store.lookup_exact("wo mei").is_empty());
    let _ = LearnedEntry::default();
}

#[test]
fn regression_round2_partial_commit_punct_abbr_paging_and_my_word_priority() {
    let mut b = MiniDictBuilder::new();
    b.add_char("你", &["ni"], -3.0);
    b.add_char("尼", &["ni"], -5.0);
    b.add_char("好", &["hao"], -3.2);
    b.add_char("号", &["hao"], -5.0);
    b.add_char("哈", &["ha"], -4.5);
    b.add_char("海", &["hai"], -4.5);
    b.add_char("汉", &["han"], -4.5);
    b.add_char("航", &["hang"], -4.5);
    b.add_char("和", &["he"], -4.5);
    b.add_char("很", &["hen"], -4.5);
    b.add_char("红", &["hong"], -4.5);
    b.add_char("后", &["hou"], -4.5);
    let nh_words: &[(&str, &[&str])] = &[
        ("你好", &["ni", "hao"]),
        ("尼号", &["ni", "hao"]),
        ("你哈", &["ni", "ha"]),
        ("你海", &["ni", "hai"]),
        ("你汉", &["ni", "han"]),
        ("你航", &["ni", "hang"]),
        ("你和", &["ni", "he"]),
        ("你很", &["ni", "hen"]),
        ("你红", &["ni", "hong"]),
        ("你后", &["ni", "hou"]),
    ];
    for (i, &(w, syls)) in nh_words.iter().enumerate() {
        b.add_word(w, syls, -3.5 - (i as f32) * 0.1);
    }

    let tmp = TempDir::new("r2");
    let user_dir = tmp.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "尼\tni\t5000\n你号\tnihao\t1\n你好\tnihao\t100\nlowword\tqqzz\t1\nhighword\tqqzz\t100\n",
    )
    .unwrap();
    let dict_path = write_dict_file(&tmp.path, &b.build(), 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: user_dir.to_string_lossy().into_owned(),
        touch: false,
    });
    assert!(eng.available());

    let my_py = eng.try_typing("nihao", 5, Field::Text);
    assert_eq!(my_py[0].text, "你好");
    assert_eq!(my_py[1].text, "你号");

    let my_custom = eng.try_typing("qqzz", 5, Field::Text);
    assert_eq!(my_custom[0].text, "highword");
    assert_eq!(my_custom[1].text, "lowword");

    eng.learn("ni", "你");
    let cands = eng.try_typing("ni", 5, Field::Text);
    assert_eq!(cands[0].text, "尼");
    assert!(cands[0].learned);

    let cands = eng.try_typing("nh", 20, Field::Text);
    let found = nh_words
        .iter()
        .filter(|&&(w, _)| cands.iter().any(|c| c.text == w))
        .count();
    assert_eq!(found, 10);

    type_str(&mut *eng, "nihao");
    let list = eng.candidates(20);
    let ni_idx = list.iter().position(|c| c.text == "你").unwrap() as i32;
    eng.highlight_at(ni_idx);
    assert!(eng.key(&Key::press(b',' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "你好，");

    type_str(&mut *eng, "nihao");
    eng.select_at(ni_idx);
    assert!(eng.key(&Key::press(b']' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "你好");

    type_str(&mut *eng, "nihao");
    eng.select_at(ni_idx);
    assert!(eng.key(&Key::press(keysym::RETURN, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "你hao");
}

// ============================================================================
// 7. Lattice deep tests: fuzzy gating, single-char backoff, monotonic length, #877
// ============================================================================

#[test]
fn lattice_fuzzy_mask_gating_exact_retention_and_one_two_diversity() {
    let mut b = MiniDictBuilder::new();
    b.add_char("走", &["zou"], -6.5);
    b.add_char("位", &["wei"], -7.0);
    b.add_char("周", &["zhou"], -6.0);
    b.add_char("围", &["wei"], -7.5);
    b.add_word("走位", &["zou", "wei"], -15.5);
    b.add_word("周围", &["zhou", "wei"], -9.6);

    b.add_char("字", &["zi"], -6.8);
    b.add_char("道", &["dao"], -6.8);
    b.add_char("知", &["zhi"], -6.2);
    b.add_word("知道", &["zhi", "dao"], -6.8);

    b.add_char("三", &["san"], -5.8);
    b.add_char("上", &["shang"], -5.2);
    b.add_char("班", &["ban"], -7.0);
    b.add_word("三班", &["san", "ban"], -12.5);
    b.add_word("上班", &["shang", "ban"], -8.2);

    b.add_char("存", &["cun"], -7.2);
    b.add_char("款", &["kuan"], -7.8);
    b.add_char("机", &["ji"], -6.9);
    b.add_char("及", &["ji"], -5.2);
    b.add_word("存款", &["cun", "kuan"], -10.5);
    b.add_word("存款机", &["cun", "kuan", "ji"], -17.6);

    b.add_char("大", &["da"], -6.0);
    b.add_char("打", &["da"], -6.8);
    b.add_char("下", &["xia"], -6.2);
    b.add_char("吓", &["xia"], -8.5);
    b.add_char("虾", &["xia"], -9.0);
    b.add_char("人", &["ren"], -4.5);
    b.add_char("仁", &["ren"], -8.2);
    b.add_word("打下", &["da", "xia"], -9.8);
    b.add_word("吓人", &["xia", "ren"], -11.5);
    b.add_word("虾仁", &["xia", "ren"], -13.2);

    b.add_char("西", &["xi"], -6.5);
    b.add_char("戏", &["xi"], -7.2);
    b.add_char("瓜", &["gua"], -7.0);
    b.add_word("西瓜", &["xi", "gua"], -8.5);
    b.add_word("打戏", &["da", "xi"], -10.5);

    b.add_char("将", &["jiang"], -6.5);
    b.add_char("姜", &["jiang"], -9.5);
    b.add_char("国", &["guo"], -5.5);
    b.add_char("果", &["guo"], -7.5);
    b.add_word("大将", &["da", "jiang"], -9.2);
    b.add_word("大江", &["da", "jiang"], -9.8);
    b.add_word("姜果", &["jiang", "guo"], -18.0);

    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(b.build()));
    let mut lat = PinyinLattice::new();
    lat.init(Arc::new(dict), false);

    lat.set_fuzzy_mask(0);
    let zw_off = lat.decode("zouwei", None, 6, false, u32::MAX);
    assert_eq!(zw_off[0].text, "走位");
    assert!(!zw_off.iter().any(|c| c.text == "周围"));

    let zd_off = lat.decode("zidao", None, 6, false, u32::MAX);
    assert_eq!(zd_off[0].text, "字道");
    assert!(!zd_off.iter().any(|c| c.text == "知道"));
    for c in lat.decode_corrections("zidao", 4) {
        assert!(c.has_slip);
    }

    lat.set_fuzzy_mask(fuzzy::S_SH);
    assert!(!lat
        .decode("sanban", None, 6, false, u32::MAX)
        .iter()
        .any(|c| c.text == "上班"));

    lat.set_fuzzy_mask(fuzzy::S_SH | fuzzy::AN_ANG);
    let sb_both = lat.decode("sanban", None, 6, false, u32::MAX);
    assert_eq!(sb_both[0].text, "上班");
    assert_eq!(sb_both[1].text, "三班");

    lat.set_fuzzy_mask(0);
    let ckj = lat.decode("cunkuanji", None, 6, false, u32::MAX);
    assert_eq!(ckj[0].text, "存款机");
    assert!(!ckj[0].sentence);

    let dxr = lat.decode("daxiaren", None, 14, false, u32::MAX);
    assert_eq!(dxr[0].text, "打下人");
    assert_eq!(dxr[1].text, "大吓人");
    assert!(dxr.iter().any(|c| c.text == "大虾仁"));

    let dxg = lat.decode("daxigua", None, 10, false, u32::MAX);
    assert_eq!(dxg[0].text, "大西瓜");
    assert_eq!(dxg[1].text, "打戏瓜");

    let djg = lat.decode("dajiangguo", None, 10, false, u32::MAX);
    assert_eq!(djg[0].text, "大将国");
    assert_eq!(djg[1].text, "大江国");

    lat.set_fuzzy_mask(fuzzy::Z_ZH);
    let zw_on = lat.decode("zouwei", None, 6, false, u32::MAX);
    assert!(zw_on.iter().take(3).any(|c| c.text == "周围"));
    assert!(zw_on.iter().take(3).any(|c| c.text == "走位"));
    assert_eq!(
        lat.decode("zidao", None, 6, false, u32::MAX)[0].text,
        "知道"
    );
}

#[test]
fn lattice_single_char_backoff_does_not_beat_real_multi_char_compounds() {
    let mut b = MiniDictBuilder::new();
    b.add_char("蒜", &["suan"], -12.5);
    b.add_char("香", &["xiang"], -9.5);
    b.add_char("算", &["suan"], -9.15);
    let w_x1 = b.add_word("想", &["xiang"], -6.95);
    let w_x2 = b.add_word("向", &["xiang"], -7.30);
    let w_da = b.add_word("大", &["da"], -7.14);
    b.add_char("虾", &["xia"], -12.07);
    b.add_char("仁", &["ren"], -10.5);
    b.add_char("鸡", &["ji"], -10.0);
    b.add_char("翅", &["chi"], -12.5);
    b.add_char("吃", &["chi"], -8.22);
    b.add_char("相", &["xiang"], -8.98);
    b.add_char("继", &["ji"], -9.49);
    b.add_word("蒜香", &["suan", "xiang"], -17.68);
    b.add_word("虾仁", &["xia", "ren"], -14.27);
    b.add_word("鸡翅", &["ji", "chi"], -14.27);
    b.add_word("相继", &["xiang", "ji"], -10.45);
    b.add_bigram(w_x1, w_da, -7.0);
    b.add_bigram(w_x2, w_da, -7.22);

    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(b.build()));
    let mut lat = PinyinLattice::new();
    lat.init(Arc::new(dict), false);
    lat.set_fuzzy_mask(0);

    let sxjc = lat.decode("suanxiangjichi", None, 6, false, u32::MAX);
    assert!(sxjc.iter().take(2).any(|c| c.text == "蒜香鸡翅"));
    let sxdxr = lat.decode("suanxiangdaxiaren", None, 6, false, u32::MAX);
    assert_eq!(sxdxr[0].text, "蒜香大虾仁");

    let real_path = real_zh_dict_path();
    assert!(
        real_path.exists(),
        "missing real zh.dict at {:?}",
        real_path
    );
    let mut rd = PinyinDict::new();
    assert!(rd.open_file(&real_path, 0, 0));
    let rd = Arc::new(rd);
    let mut rl = PinyinLattice::new();
    rl.init(rd.clone(), false);
    rl.set_fuzzy_mask(0);

    let jc = rl.decode("suanxiangjichi", None, 6, false, u32::MAX);
    assert!(jc.iter().take(4).any(|c| c.text == "蒜香鸡翅"));

    let dxr = rl.decode("suanxiangdaxiaren", None, 6, false, u32::MAX);
    assert!(dxr[0].text.starts_with("蒜香"), "got {}", dxr[0].text);
    assert!(dxr.iter().take(4).any(|c| c.text == "蒜香大虾仁"));

    let mut store = UserStore::new();
    store.init("", Some(rd.clone()), None);
    store.learn("da xia ren", "大虾仁", true);
    let dxr_l = rl.decode("suanxiangdaxiaren", Some(&store), 6, false, u32::MAX);
    assert_eq!(dxr_l[0].text, "蒜香大虾仁");

    let cafz = rl.decode("changanfuzhi", None, 6, false, u32::MAX);
    let changan_head = cafz
        .iter()
        .take(4)
        .filter(|c| c.text.starts_with("长安"))
        .count();
    assert!(changan_head < 4);

    assert_eq!(
        rl.decode("yangzhiganlu", None, 6, false, u32::MAX)[0].text,
        "杨枝甘露"
    );
    let tsg = rl.decode("tushuguanxinjinhenduoshu", None, 6, false, u32::MAX);
    assert!(tsg.iter().take(4).any(|c| c.text == "图书馆新进很多书"));
    assert_eq!(
        rl.decode("zhanlue", None, 6, false, u32::MAX)[0].text,
        "战略"
    );
    assert_eq!(
        rl.decode("nuedai", None, 6, false, u32::MAX)[0].text,
        "虐待"
    );

    // Multi-segment commit on real zh.dict
    let tmp = TempDir::new("multiseg-real");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), true);
    type_str(&mut *eng, "shiqinghuayidechangjing");
    let pre = eng.candidates(30);
    let sqhy_idx = pre.iter().position(|c| c.text == "诗情画意").unwrap() as i32;
    eng.select_at(sqhy_idx);
    assert!(eng.composing());
    while eng.composing() {
        eng.select_at(0);
    }
    assert!(eng.take_commit().starts_with("诗情画意"));
    let recalled = eng.try_typing("shiqinghuayi", 6, Field::Text);
    assert_eq!(recalled[0].text, "诗情画意");
    assert!(recalled[0].learned);
}

#[test]
fn engine_multi_segment_commit_learns_multi_char_spans_skips_single_char() {
    let tmp = TempDir::new("multiseg");
    let mut db = MiniDictBuilder::new();
    db.add_word("诗情画意", &["shi", "qing", "hua", "yi"], -14.0);
    db.add_word("事情", &["shi", "qing"], -8.0);
    db.add_word("华裔", &["hua", "yi"], -9.0);
    db.add_char("的", &["de"], -5.0);
    db.add_char("得", &["de"], -6.0);
    db.add_word("场景", &["chang", "jing"], -10.0);
    db.add_word("长景", &["chang", "jing"], -11.0);
    let dict_path = write_dict_file(&tmp.path, &db.build(), 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path.clone(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    eng.apply_settings(&Settings::default(), true);

    type_str(&mut *eng, "shiqinghuayidechangjing");
    let p1 = eng
        .candidates(20)
        .iter()
        .position(|c| c.text == "诗情画意")
        .unwrap() as i32;
    eng.select_at(p1);
    let p2 = eng
        .candidates(20)
        .iter()
        .position(|c| c.text == "得")
        .unwrap() as i32;
    eng.select_at(p2);
    let p3 = eng
        .candidates(20)
        .iter()
        .position(|c| c.text == "长景")
        .unwrap() as i32;
    eng.select_at(p3);
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "诗情画意得长景");

    let sq = eng.try_typing("shiqinghuayi", 6, Field::Text);
    assert_eq!(sq[0].text, "诗情画意");
    assert!(sq[0].learned);
    let cj = eng.try_typing("changjing", 6, Field::Text);
    assert_eq!(cj[0].text, "长景");
    assert!(cj[0].learned);
    let de = eng.try_typing("de", 6, Field::Text);
    assert_eq!(de[0].text, "的");
    assert!(!de[0].learned);

    let tmp2 = TempDir::new("multiseg-rem");
    let mut eng2 = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp2.str(),
        touch: false,
    });
    eng2.apply_settings(&Settings::default(), true);
    type_str(&mut *eng2, "shiqinghuayidechangjing");
    let idx2 = eng2
        .candidates(20)
        .iter()
        .position(|c| c.text == "诗情画意")
        .unwrap() as i32;
    eng2.select_at(idx2);
    let rem2 = eng2.candidates(6);
    assert_eq!(rem2[0].text, "的场景");
    assert!(rem2[0].sentence);
    eng2.select_at(0);
    assert_eq!(eng2.take_commit(), "诗情画意的场景");
    assert!(eng2.try_typing("shiqinghuayi", 6, Field::Text)[0].learned);
    let dcj = eng2.try_typing("dechangjing", 6, Field::Text);
    assert_eq!(dcj[0].text, "的场景");
    assert!(!dcj[0].learned);
}

#[test]
fn engine_preceding_context_activates_word_bigrams_before_lm() {
    let tmp = TempDir::new("prev-bigram");
    let mut db = MiniDictBuilder::new();
    let w_jiang = db.add_word("讲", &["jiang"], -6.0);
    let w_lishi = db.add_word("历史", &["li", "shi"], -6.5);
    db.add_word("人民", &["ren", "min"], -6.0);
    let w_min = db.add_word("民", &["min"], -7.0);
    db.add_word("股市", &["gu", "shi"], -5.5);
    let w_story = db.add_word("故事", &["gu", "shi"], -8.5);
    let w_shi_common = db.add_word("事", &["shi"], -4.5);
    let w_shi_hist = db.add_word("史", &["shi"], -8.0);
    db.add_word("看", &["kan"], -5.0);
    db.add_bigram(w_jiang, w_story, -1.2);
    db.add_bigram(w_lishi, w_shi_hist, -1.0);
    db.add_bigram(w_min, w_shi_common, -1.0);
    db.add_t2s_char("講", "讲");

    let bytes = db.build();
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(bytes.clone()));
    assert_eq!(dict.resolve_trailing_word_id("讲"), w_jiang);
    assert_eq!(dict.resolve_trailing_word_id("看历史"), w_lishi);
    assert_eq!(dict.resolve_trailing_word_id("讲，"), u32::MAX);
    assert_eq!(dict.resolve_trailing_word_id("讲 "), u32::MAX);
    assert_eq!(dict.resolve_trailing_word_id("讲abc"), u32::MAX);
    assert_eq!(dict.resolve_trailing_word_id("人民"), u32::MAX);

    let dict_path = write_dict_file(&tmp.path, &bytes, 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    eng.apply_settings(&Settings::default(), false);

    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "股市");
    eng.clear();

    eng.set_context("讲", "", false);
    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "故事");
    eng.clear();

    eng.set_context("講", "", false);
    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "故事");
    eng.clear();

    eng.set_context("看历史", "", false);
    type_str(&mut *eng, "shi");
    assert_eq!(eng.candidates(4)[0].text, "史");
    eng.clear();

    for broken in ["讲，", "讲 ", "讲123", ""] {
        eng.set_context(broken, "", false);
        type_str(&mut *eng, "gushi");
        assert_eq!(eng.candidates(4)[0].text, "股市");
        eng.clear();
    }

    type_str(&mut *eng, "jiang");
    eng.select_at(0);
    assert_eq!(eng.take_commit(), "讲");
    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "故事");
    eng.clear();

    eng.set_context("", "", false);
    type_str(&mut *eng, "jianggushi");
    let idx = eng
        .candidates(12)
        .iter()
        .position(|c| c.text == "讲")
        .unwrap() as i32;
    eng.select_at(idx);
    assert_eq!(eng.candidates(4)[0].text, "故事");
    eng.clear();

    eng.set_context("讲", "", false);
    eng.set_field(Field::Password);
    eng.set_field(Field::Text);
    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "股市");
    eng.clear();

    eng.set_context("讲", "", false);
    eng.forget();
    type_str(&mut *eng, "gushi");
    assert_eq!(eng.candidates(4)[0].text, "股市");
}

#[test]
fn lattice_monotonic_descending_length_order_across_pages() {
    let expect_desc = |list: &[DecodedCandidate], label: &str| {
        assert!(!list.is_empty(), "{label}");
        let mut prev = cp_count(&list[0].text);
        for (i, c) in list.iter().enumerate().skip(1) {
            let len = cp_count(&c.text);
            assert!(
                len <= prev,
                "{label} length increased at {i}: {} ({prev}) -> {} ({len})",
                list[i - 1].text,
                c.text
            );
            prev = len;
        }
    };

    let mut b = MiniDictBuilder::new();
    b.add_char("大", &["da"], -5.0);
    b.add_char("打", &["da"], -5.5);
    b.add_char("达", &["da"], -6.0);
    b.add_char("答", &["da"], -6.5);
    b.add_char("搭", &["da"], -7.0);
    b.add_char("下", &["xia"], -5.2);
    b.add_char("侠", &["xia"], -6.5);
    b.add_char("夏", &["xia"], -6.8);
    b.add_char("虾", &["xia"], -7.5);
    b.add_char("瞎", &["xia"], -8.0);
    b.add_char("吓", &["xia"], -8.2);
    b.add_char("西", &["xi"], -6.0);
    b.add_char("人", &["ren"], -4.8);
    b.add_char("仁", &["ren"], -7.2);
    b.add_char("任", &["ren"], -7.5);
    b.add_word("打下", &["da", "xia"], -9.0);
    b.add_word("大侠", &["da", "xia"], -9.5);
    b.add_word("大夏", &["da", "xia"], -9.8);
    b.add_word("大虾", &["da", "xia"], -10.0);
    b.add_word("打瞎", &["da", "xia"], -10.5);
    b.add_word("大西", &["da", "xi"], -9.2);
    b.add_word("吓人", &["xia", "ren"], -10.2);
    b.add_word("虾仁", &["xia", "ren"], -11.0);

    b.add_char("中", &["zhong"], -5.0);
    b.add_char("种", &["zhong"], -6.0);
    b.add_char("重", &["zhong"], -6.2);
    b.add_char("国", &["guo"], -5.2);
    b.add_char("古", &["gu"], -6.5);
    b.add_word("中国", &["zhong", "guo"], -7.5);
    b.add_word("钟国", &["zhong", "guo"], -10.0);
    b.add_word("中古", &["zhong", "gu"], -9.0);
    b.add_word("中国人", &["zhong", "guo", "ren"], -9.0);

    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(b.build()));
    let mut lat = PinyinLattice::new();
    lat.init(Arc::new(dict), false);

    let dxr = lat.decode("daxiaren", None, 40, false, u32::MAX);
    assert!(dxr[0].sentence);
    expect_desc(&dxr, "synthetic daxiaren");
    let idx5 = dxr.iter().position(|c| c.text == "打瞎").unwrap();
    let idx1 = dxr.iter().position(|c| c.text == "大").unwrap();
    assert!(idx5 < idx1);
    let idx3 = dxr.iter().position(|c| c.text == "大虾仁").unwrap();
    let idx2 = dxr.iter().position(|c| c.text == "打下").unwrap();
    assert!(idx3 < idx2);

    let zgr = lat.decode("zhongguoren", None, 40, false, u32::MAX);
    assert!(!zgr[0].sentence);
    assert_eq!(zgr[0].text, "中国人");
    expect_desc(&zgr, "synthetic zhongguoren");

    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let mut rd = PinyinDict::new();
    assert!(rd.open_file(&real_path, 0, 0));
    let mut rl = PinyinLattice::new();
    rl.init(Arc::new(rd), false);
    for input in [
        "nihaoma",
        "daxiaren",
        "weijianwei",
        "cunkuanji",
        "ranqifei",
        "zhongguoren",
        "shoudongfugaianzhuang",
        "ranqifeizhangjia",
        "ceshi",
        "shenji",
    ] {
        expect_desc(&rl.decode(input, None, 48, false, u32::MAX), input);
    }
}

#[test]
fn lattice_deep_first_syllable_common_chars_reachable_on_exact_multi_syllable_877() {
    let mut b = MiniDictBuilder::new();
    let common_chars = [
        "及", "即", "集", "级", "机", "记", "基", "计", "继", "技", "几", "己", "季", "极", "既",
        "际", "吉", "急", "纪", "击", "积", "济", "籍", "辑", "暨", "激", "鸡", "挤", "祭", "寄",
        "绩", "迹", "剂", "疾", "藉", "姬", "圾", "忌", "脊", "肌",
    ];
    for (i, &ch) in common_chars.iter().enumerate() {
        b.add_char(ch, &["ji"], -7.0 - 0.15 * (i as f32));
    }
    b.add_char("敇", &["ji"], -16.5);
    b.add_char("䇲", &["ji"], -18.0);
    b.add_char("务", &["wu"], -8.0);
    b.add_char("处", &["chu"], -8.2);
    b.add_char("主", &["zhu"], -8.4);
    b.add_word("机务", &["ji", "wu"], -11.0);
    b.add_word("机务处", &["ji", "wu", "chu"], -13.0);

    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(b.build()));
    let mut lat = PinyinLattice::new();
    lat.init(Arc::new(dict), false);

    let res = lat.decode("jiwuchuzhu", None, 128, false, u32::MAX);
    assert_eq!(res[0].preedit, "ji wu chu zhu");
    for (i, &ch) in common_chars.iter().enumerate() {
        assert!(
            res.iter().any(|c| c.text == ch),
            "missing common first-syllable char #{i}: {ch}"
        );
    }
    assert!(!res.iter().any(|c| c.text == "敇" || c.text == "䇲"));

    // Real zh.dict #877 verification
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let mut rd = PinyinDict::new();
    assert!(rd.open_file(&real_path, 0, 0));
    let mut rl = PinyinLattice::new();
    rl.init(Arc::new(rd), false);

    let off = rl.decode("jiwuchuzhu", None, 200, false, u32::MAX);
    assert!(off.len() > 100);
    assert_eq!(off[0].preedit, "ji wu chu zhu");
    for expected in ["机务处", "机务", "及", "吉", "鸡", "挤", "寄", "绩", "疾"] {
        assert!(
            off.iter().any(|c| c.text == expected),
            "missing expected candidate in jiwuchuzhu (fuzzy=0): {expected}"
        );
    }

    let exact_zu = rl.decode("jiwuchuzu", None, 200, false, u32::MAX);
    assert!(exact_zu.len() > 100);
    assert_eq!(exact_zu[0].text, "吉屋出租");
    assert!(exact_zu.iter().any(|c| c.text == "吉"));
    assert!(exact_zu.iter().any(|c| c.text == "寄"));

    rl.set_fuzzy_mask(fuzzy::Z_ZH);
    let fuzzy_on = rl.decode("jiwuchuzhu", None, 200, false, u32::MAX);
    assert!(fuzzy_on.len() > 100);
    assert_eq!(fuzzy_on[0].text, "吉屋出租");
    assert!(fuzzy_on.iter().any(|c| c.text == "吉"));

    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(eng.available());
    type_str(&mut *eng, "jiwuchuzhu");
    let c33 = eng.candidates(33);
    let c128 = eng.candidates(128);
    assert_eq!(c33.len(), 33);
    assert!(c128.len() > 100);
    for i in 0..c33.len() {
        assert_eq!(c33[i].text, c128[i].text, "diverged at {i}");
    }
    assert!(c128.iter().any(|c| c.text == "吉"));
    assert!(c128.iter().any(|c| c.text == "寄"));
}

// ============================================================================
// 8. Real zh.dict #759/#760/#804 parity & Nine-Key (T9) tests
// ============================================================================

#[test]
fn lattice_real_dict_learned_prefix_single_char_surfacing_and_cnen_hybrids() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let mut rd = PinyinDict::new();
    assert!(rd.open_file(&real_path, 0, 0));
    let rd = Arc::new(rd);
    let mut lat = PinyinLattice::new();
    lat.init(rd.clone(), false);

    let mut store = UserStore::new();
    store.init("", Some(rd.clone()), None);
    store.learn("shui xi", "水洗", true);
    store.learn("shen", "身", true);

    for st in [None, Some(&store)] {
        let c = lat.decode("shuixing", st, 12, false, u32::MAX);
        assert!(c.len() >= 3);
        assert_eq!(c[0].text, "睡醒");
        assert_eq!(c[0].preedit, "shui xing");
        for item in &c {
            assert_ne!(item.preedit, "shui xi n g");
            assert_ne!(item.text, "水洗那个");
            assert_ne!(item.text, "水洗哪个");
        }
    }

    for st in [None, Some(&store)] {
        let c = lat.decode("shenji", st, 15, false, u32::MAX);
        assert!(c.len() >= 8);
        assert_eq!(c[0].text, "审计");
        assert_eq!(c[1].text, "神级");
        assert_eq!(c[2].text, "神迹");
        for (i, item) in c.iter().enumerate().take(6) {
            assert!(!item.sentence, "unexpected synthetic at {i}: {}", item.text);
        }
        let single_pos = c.iter().position(|x| x.raw_end < 6).unwrap();
        for x in &c[..single_pos] {
            assert_eq!(x.raw_end, 6);
        }
        for x in &c[single_pos..] {
            assert!(x.raw_end < 6 || x.sentence);
        }
    }

    // ceshi
    let ceshi = lat.decode("ceshi", None, 128, false, u32::MAX);
    assert_eq!(ceshi[0].text, "测试");
    let mut prev_len = cp_count(&ceshi[0].text);
    for item in &ceshi {
        for bad in [
            "从而",
            "差额",
            "尺蛾属",
            "从而使",
            "测是",
            "敇",
            "䇲",
            "㥽",
            "側",
        ] {
            assert_ne!(item.text, bad);
        }
        let len = cp_count(&item.text);
        assert!(len <= prev_len, "length increased at {}", item.text);
        prev_len = len;
    }

    // dae
    let dae = lat.decode("dae", None, 64, false, u32::MAX);
    assert_eq!(dae[0].text, "大额");
    let mut seen_prefix = false;
    for item in &dae {
        for partial in ["达尔", "大二", "大恩", "大耳", "达恩"] {
            assert_ne!(item.text, partial);
        }
        if item.raw_end < 3 {
            seen_prefix = true;
        } else if seen_prefix {
            assert!(item.sentence);
        }
    }

    // jintian, shiji, yishi, de, ang, pi'an, xi'ang, nihaoma
    let jintian = lat.decode("jintian", None, 12, false, u32::MAX);
    assert!(jintian.iter().position(|c| c.text == "今").unwrap() <= 4);

    let shiji = lat.decode("shiji", None, 128, false, u32::MAX);
    let shi_pos = shiji.iter().position(|c| c.text == "是").unwrap();
    assert!(shiji[..shi_pos].iter().all(|c| c.raw_end == 5));

    let yishi = lat.decode("yishi", None, 128, false, u32::MAX);
    let yi_pos = yishi
        .iter()
        .position(|c| c.text == "以" || c.text == "一")
        .unwrap();
    assert!(yishi[..yi_pos].iter().all(|c| c.raw_end == 5));

    let de = lat.decode("de", None, 15, false, u32::MAX);
    let di_pos = de.iter().position(|c| c.text == "地").unwrap();
    assert!(di_pos <= 4);
    if let Some(dier_pos) = de.iter().position(|c| c.text == "第二") {
        assert!(di_pos < dier_pos);
    }

    let ang = lat.decode("ang", None, 60, false, u32::MAX);
    let ang_pos = ang.iter().position(|c| c.text == "肮").unwrap();
    assert!(ang_pos <= 4);
    let an_pos = ang.iter().position(|c| c.text == "安").unwrap();
    assert!(an_pos > ang_pos);

    let pian = lat.decode("pi'an", None, 30, false, u32::MAX);
    assert!(pian.len() >= 10);
    assert_eq!(pian[0].preedit, "pi an");
    let xiang = lat.decode("xi'ang", None, 30, false, u32::MAX);
    assert!(xiang.len() >= 10);
    assert_eq!(xiang[0].preedit, "xi ang");

    let nihaoma = lat.decode("nihaoma", None, 40, false, u32::MAX);
    assert!(nihaoma.iter().any(|c| c.text == "你好嘛"));

    let rank_of = |input: &str, target: &str, limit: i32| -> Option<usize> {
        lat.decode(input, None, limit, false, u32::MAX)
            .iter()
            .position(|c| c.text == target)
    };
    assert!(rank_of("xian", "西安", 20).unwrap() <= 10);
    assert!(rank_of("huan", "华南", 60).is_some());
    assert!(rank_of("tian", "提案", 20).unwrap() <= 8);
    assert!(rank_of("yuan", "预案", 20).unwrap() <= 15);

    // huahaole with learned fragments
    let mut hua_store = UserStore::new();
    hua_store.init("", Some(rd.clone()), None);
    for (c, t) in [
        ("hu", "糊"),
        ("a", "啊"),
        ("ha", "哈"),
        ("o", "哦"),
        ("a ha", "啊哈"),
    ] {
        hua_store.learn(c, t, true);
    }
    let hhl = lat.decode("huahaole", Some(&hua_store), 12, false, u32::MAX);
    assert_eq!(hhl[0].preedit, "hua hao le");
    assert!(!hhl.iter().any(|c| c.text == "糊啊哈哦了"));

    // weijianwei OOV
    let mut wjw_store = UserStore::new();
    wjw_store.init("", Some(rd), None);
    for _ in 0..5 {
        wjw_store.learn("wei ji", "危机", true);
        wjw_store.learn("an wei", "安慰", true);
        wjw_store.learn("wei", "微", true);
        wjw_store.learn("ji", "吉", true);
        wjw_store.learn("an", "安", true);
    }
    for st in [None, Some(&wjw_store)] {
        let wjw = lat.decode("weijianwei", st, 40, false, u32::MAX);
        assert!(wjw.len() >= 25);
        assert_eq!(wjw[0].preedit, "wei jian wei");
        assert!(!wjw.iter().any(|c| c.text == "危机安慰"));
        assert!(wjw.iter().take(6).filter(|c| c.sentence).count() <= 2);
        let wei_pos = wjw.iter().position(|c| c.text == "卫").unwrap();
        assert!(wei_pos <= 18);
        assert_eq!(wjw[wei_pos].raw_end, 3);
        assert!(wjw.iter().any(|c| c.text == "委" && c.raw_end == 3));
    }

    // #769 determinism
    let sd1 = lat.decode("shoudongfugaianzhuang", None, 30, false, u32::MAX);
    let sd2 = lat.decode("shoudongfugaianzhuang", None, 30, false, u32::MAX);
    assert_eq!(sd1[0].text, "手动覆盖安装");
    assert_eq!(sd1.len(), sd2.len());
    for (a, b) in sd1.iter().zip(sd2.iter()) {
        assert_eq!(a.text, b.text);
    }

    // #804 CN-EN hybrids
    let txu = lat.decode("txu", None, 15, false, u32::MAX);
    assert_eq!(txu[0].text, "T恤");
    assert!(txu.iter().any(|c| c.text == "T裇"));
    for c in &txu {
        assert!(!c.has_passthrough);
        assert!(!c.text.ends_with('u'));
    }
    for (input, want) in [
        ("agu", "A股"),
        ("bchao", "B超"),
        ("kge", "K歌"),
        ("ptu", "P图"),
        ("cpan", "C盘"),
        ("upan", "U盘"),
        ("vxin", "V信"),
        ("xguang", "X光"),
        ("bilibili", "哔哩哔哩"),
        ("ai", "爱"),
        ("bug", "不过"),
        ("cp", "产品"),
        ("aq", "安全"),
    ] {
        let list = lat.decode(input, None, 15, false, u32::MAX);
        assert_eq!(list[0].text, want, "input={input}");
        assert!(list.iter().all(|c| !c.has_passthrough));
    }
    for (input, bad) in [
        ("kren", "K人"),
        ("pmin", "P民"),
        ("gdian", "G点"),
        ("kfen", "K粉"),
        ("kshu", "K书"),
        ("ndang", "N挡"),
        ("mjin", "M巾"),
        ("kzai", "K仔"),
    ] {
        let list = lat.decode(input, None, 10, false, u32::MAX);
        assert_ne!(list[0].text, bad, "CC-CEDICT hijacked #1 on {input}");
    }
    assert!(rank_of("nia", "你啊", 4).is_some());
    assert!(rank_of("hai'a", "还啊", 4).is_some());
}

#[test]
fn nine_key_words_sentences_sidebar_learning_and_real_dict_smoke() {
    let tmp = TempDir::new("ninekey");
    let dict_path = write_dict_file(&tmp.path, &make_standard_test_dict(), 0);
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());
    eng.set_keys(Keys::NineKey, false);

    // "nihao" in T9 = "64426"
    assert_eq!(to_nine_key_digits("nihao"), "64426");
    type_str(&mut *eng, "64426");
    assert!(eng.composing());
    let cands = eng.candidates(10);
    assert!(cands.iter().any(|c| c.text == "你好"));

    // Sidebar syllable prefixes available
    let sidebar = eng.syllable_prefixes();
    assert!(!sidebar.is_empty());
    let ni_sb = sidebar.iter().position(|s| s == "ni").unwrap();
    assert!(eng.select_syllable_prefix(ni_sb as i32));
    assert!(eng.candidates(10).iter().any(|c| c.text == "你好"));

    // Select & commit
    eng.select_at(0);
    assert!(!eng.composing());
    assert!(!eng.take_commit().is_empty());

    // Switching back to 26-key Letters works cleanly
    eng.set_keys(Keys::Letters, false);
    assert_eq!(eng.try_typing("nihao", 4, Field::Text)[0].text, "你好");

    // Real zh.dict 9-key smoke + 26-digit latency check
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let mut rd = PinyinDict::new();
    assert!(rd.open_file(&real_path, 0, 0));
    let mut rl = PinyinLattice::new();
    rl.init(Arc::new(rd), true);

    let r1 = rl.decode_nine_key("64426", &[], None, 12, false, u32::MAX);
    assert_eq!(r1.candidates[0].text, "你好");
    assert!(r1.sidebar.iter().any(|s| s.text == "ni"));

    let r2 = rl.decode_nine_key("94664486", &[], None, 12, false, u32::MAX);
    assert_eq!(r2.candidates[0].text, "中国");

    // 26-digit sequence: "woyexihuanchihuoguo" (19) -> "womendouxihuanchihuoguoma" (25) -> 26 digits
    let digits26 = to_nine_key_digits("womendouxihuanchihuoguoma");
    let t0 = Instant::now();
    let r26 = rl.decode_nine_key(&digits26, &[], None, 12, false, u32::MAX);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(!r26.candidates.is_empty());
    assert!(
        elapsed_ms < 250.0,
        "26-digit nine-key decode too slow: {elapsed_ms:.2} ms"
    );
}

// ============================================================================
// 9. Real PinyinEngine + WubiEngine Z-key assist / Pinyin fallback integration
// ============================================================================

#[test]
fn wubi_pinyin_fallback_integration_with_real_dicts() {
    let zh_path = real_zh_dict_path();
    let wb_path = repo_file("data/wubi/wb86.dict");
    assert!(zh_path.exists(), "missing {:?}", zh_path);
    assert!(wb_path.exists(), "missing {:?}", wb_path);

    let tmp = TempDir::new("wubi-py-int");
    let mut py = make_pinyin(&PinyinPaths {
        dict_file: zh_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(py.available());

    let mut wb = sebtype_wubi::make_wubi(sebtype_wubi::WubiPaths {
        dict_file: wb_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        pinyin_fallback: Some(py),
        lm_score: None,
    });
    assert!(wb.available());

    // 1. Z-key Pinyin reverse lookup: "znihao" -> surfaces "你好" with its Wubi code hint
    type_str(&mut *wb, "znihao");
    assert!(wb.composing());
    let z_cands = wb.candidates(10);
    let nh = z_cands
        .iter()
        .find(|c| c.text == "你好")
        .expect("expected 你好 in Wubi Z-key Pinyin assist");
    assert!(
        !nh.comment.is_empty(),
        "expected Wubi reverse-lookup hint on 你好"
    );
    wb.select_at(z_cands.iter().position(|c| c.text == "你好").unwrap() as i32);
    assert!(!wb.composing());
    assert_eq!(wb.take_commit(), "你好");

    // 2. Pure Wubi code still works normally ("wqiy" or "g" -> 一)
    type_str(&mut *wb, "g");
    assert_eq!(wb.candidates(4)[0].text, "一");
    wb.clear();

    // 3. Pinyin fallback when typing a multi-syllable Pinyin string ("zhongguo" has no 8-char Wubi code)
    type_str(&mut *wb, "zhongguo");
    let fb_cands = wb.candidates(6);
    assert!(
        fb_cands.iter().any(|c| c.text == "中国"),
        "expected Pinyin fallback 中国 in Wubi 混输, got {:?}",
        fb_cands.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

fn make_qwerty_layout() -> Layout {
    const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
    const INDENT: [i32; 3] = [0, 54, 162];
    const W: i32 = 108;
    const H: i32 = 160;
    let mut keys = Vec::new();
    for (r, row) in ROWS.iter().enumerate() {
        for (i, &b) in row.iter().enumerate() {
            keys.push(KeyRect {
                code: b as u32,
                x: INDENT[r] + (i as i32) * W,
                y: (r as i32) * H,
                width: W,
                height: H,
            });
        }
    }
    Layout {
        width: 1080,
        height: 480,
        keys,
    }
}

fn key_center(layout: &Layout, ch: u8) -> (i32, i32) {
    let kr = layout
        .keys
        .iter()
        .find(|k| k.code == ch as u32)
        .expect("missing key in layout");
    (kr.x + kr.width / 2, kr.y + kr.height / 2)
}

fn press_at(eng: &mut dyn Engine, ch: u8, x: i32, y: i32) {
    let mut k = Key::press(ch as u32, 0);
    k.x = x;
    k.y = y;
    eng.key(&k);
}

#[test]
fn spatial_touch_layout_disambiguation_and_tap_sync() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(eng.available());

    // Degenerate layouts (w <= 0 || h <= 0) must be rejected safely without panics.
    eng.set_layout(&Layout {
        width: 0,
        height: 0,
        keys: vec![
            KeyRect {
                code: b'a' as u32,
                x: 0,
                y: 0,
                width: 0,
                height: 160,
            },
            KeyRect {
                code: b's' as u32,
                x: 100,
                y: 0,
                width: 108,
                height: -10,
            },
        ],
    });
    type_str(&mut *eng, "nihao");
    assert_eq!(eng.candidates(6)[0].text, "你好");
    eng.clear();

    let layout = make_qwerty_layout();
    eng.set_layout(&layout);

    // 1. Ambiguous edge tap near t|y border on `mingyian` promotes `明天` to rank #1 immediately.
    let (yx, yy) = key_center(&layout, b'y');
    for (i, &b) in b"mingyian".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        if i == 4 {
            // Land near left edge of `y`, close to `t` (dx = -0.40 key widths).
            press_at(&mut *eng, b, yx - 43, yy);
        } else {
            press_at(&mut *eng, b, cx, cy);
        }
    }
    let ming_edge = eng.candidates(6);
    assert_eq!(
        ming_edge[0].text,
        "明天",
        "expected 明天 at #1 on t|y border tap, got {:?}",
        ming_edge.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
    eng.clear();

    // 2. Spatial disambiguation on `fongzuo` (`f` sits between `d` and `g`):
    //    tapping near `d|f` border chooses `动作`, tapping near `f|g` border chooses `工作`.
    let (fx, fy) = key_center(&layout, b'f');
    for (i, &b) in b"fongzuo".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        if i == 0 {
            press_at(&mut *eng, b, fx - 45, fy);
        } else {
            press_at(&mut *eng, b, cx, cy);
        }
    }
    let fong_d = eng.candidates(6);
    assert_eq!(
        fong_d[0].text,
        "动作",
        "expected 动作 at #1 on d|f border tap, got {:?}",
        fong_d.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
    eng.clear();

    for (i, &b) in b"fongzuo".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        if i == 0 {
            press_at(&mut *eng, b, fx + 45, fy);
        } else {
            press_at(&mut *eng, b, cx, cy);
        }
    }
    let fong_g = eng.candidates(6);
    assert_eq!(
        fong_g[0].text,
        "工作",
        "expected 工作 at #1 on f|g border tap, got {:?}",
        fong_g.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
    eng.clear();

    // 3. Dead-center taps on exact-protect words keep exact words at rank #1 with zero clutter.
    for (py, want, forbidden) in [
        ("zouwei", &["走位"][..], "周围"),
        ("doushao", &["都少"][..], "多少"),
        ("suanxiang", &["蒜香"][..], "双向"),
        ("gongshi", &["共识", "公式"][..], "公司"),
        ("zishi", &["姿势"][..], "只是"),
        ("zidao", &["自导"][..], "知道"),
        ("changan", &["长安", "长按"][..], "长安南"),
    ] {
        for &b in py.as_bytes() {
            let (cx, cy) = key_center(&layout, b);
            press_at(&mut *eng, b, cx, cy);
        }
        let cands = eng.candidates(6);
        assert!(
            want.contains(&cands[0].text.as_str()),
            "dead-center tap on {py} failed: {:?}",
            cands.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(
            !cands.iter().any(|c| c.text == forbidden),
            "dead-center tap on {py} leaked {forbidden}: {:?}",
            cands.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        eng.clear();
    }

    // 4. Tap vector synchronization across cursor movement, mid-insert, apostrophe,
    //    backspace, forward delete, and partial prefix lock.
    for &b in b"mingxan".iter() {
        let (cx, cy) = key_center(&layout, b);
        press_at(&mut *eng, b, cx, cy);
    }
    eng.key(&Key::press(keysym::LEFT, 0));
    eng.key(&Key::press(keysym::LEFT, 0));
    eng.key(&Key::press(keysym::BACK_SPACE, 0)); // deletes 'x' -> "mingan"
    press_at(&mut *eng, b'y', yx - 43, yy); // insert 'y' near t|y border
    let (ix, iy) = key_center(&layout, b'i');
    press_at(&mut *eng, b'i', ix, iy); // -> "mingyian"
    eng.key(&Key::press(b'\'' as u32, 0));
    eng.key(&Key::press(keysym::BACK_SPACE, 0));
    eng.key(&Key::press(keysym::RIGHT, 0));
    eng.key(&Key::press(keysym::DELETE, 0)); // deletes trailing 'n'
    let (nx, ny) = key_center(&layout, b'n');
    press_at(&mut *eng, b'n', nx, ny); // restores "mingyian"
    assert_eq!(eng.candidates(6)[0].text, "明天");
    eng.clear();
}

#[test]
fn adjacent_key_brush_insertion_and_user_store_typo_recovery() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let tmp = TempDir::new("brush_user_typo");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());

    // 1. Accidental adjacent-key brush insertions recover cleanly.
    for (typed, want) in [("nihsao", "你好"), ("mingtyian", "明天")] {
        type_str(&mut *eng, typed);
        let cands = eng.candidates(6);
        assert_eq!(
            cands[0].text,
            want,
            "brush insertion {typed} failed: {:?}",
            cands.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        eng.clear();
    }

    // 2. Disabled fuzzy guard: valid zh/ch/sh syllables must NOT leak z/c/s via brush deletion.
    for (typed, forbidden) in [("shui", "岁"), ("zhu", "足"), ("chu", "粗")] {
        let corrs = eng.corrections(typed, 4);
        assert!(
            !corrs.iter().any(|c| c.text == forbidden),
            "brush insertion leaked disabled fuzzy on {typed}: {:?}",
            corrs.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    // 3. Learned multi-character phrase typo recovery via UserStore in decode & corrections.
    eng.learn("sai bo da zi", "赛博打字");
    let corrs = eng.corrections("saibodazo", 4);
    assert!(
        corrs.iter().any(|c| c.text == "赛博打字"),
        "expected learned phrase 赛博打字 in corrections for saibodazo, got {:?}",
        corrs.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
}

#[test]
fn off_center_clean_taps_do_not_flood_or_evict_and_set_layout_clears_stale_taps() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let tmp = TempDir::new("off_center_and_layout");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());

    let portrait = make_qwerty_layout();
    eng.set_layout(&portrait);

    // 1. Clean `xuhetong` with `x` offset 0.36w (and even 0.40w) must preserve `续合同`
    //    on page 1 identically to dead-center typing, and never flood page 1 with dead-center
    //    edits like `血统`, `学童`, `须贺町`, or `系合同`.
    eng.clear();
    for &b in b"xuhetong" {
        let (cx, cy) = key_center(&portrait, b);
        press_at(&mut *eng, b, cx, cy);
    }
    let dead_center_xu: Vec<String> = eng.candidates(12).into_iter().map(|c| c.text).collect();
    assert!(
        dead_center_xu.iter().take(6).any(|c| c == "续合同"),
        "dead-center xuhetong missing 续合同: {dead_center_xu:?}"
    );

    let (xx, xy) = key_center(&portrait, b'x');
    for dx in [39, -39, 43, -43] {
        eng.clear();
        for (i, &b) in b"xuhetong".iter().enumerate() {
            let (cx, cy) = key_center(&portrait, b);
            press_at(
                &mut *eng,
                b,
                if i == 0 { xx + dx } else { cx },
                if i == 0 { xy } else { cy },
            );
        }
        let cands: Vec<String> = eng.candidates(60).into_iter().map(|c| c.text).collect();
        assert_eq!(
            &cands[..4],
            &dead_center_xu[..4],
            "off-center xuhetong (dx={dx}) diverged from dead-center top-4: {:?}",
            &cands[..cands.len().min(8)]
        );
        assert!(
            cands.iter().take(6).any(|c| c == "续合同"),
            "off-center xuhetong (dx={dx}) evicted 续合同 from page 1: {:?}",
            &cands[..cands.len().min(8)]
        );
        for spam in ["血统", "学童", "须贺町", "系合同"] {
            assert!(
                !cands.iter().take(6).any(|c| c == spam),
                "off-center xuhetong (dx={dx}) flooded page 1 with {spam}: {:?}",
                &cands[..cands.len().min(8)]
            );
        }
    }

    // 2. Clean `zouweihenhao` with off-center clean taps keeps `走位很好` at #1.
    eng.clear();
    for (i, &b) in b"zouweihenhao".iter().enumerate() {
        let (cx, cy) = key_center(&portrait, b);
        let dx = if i == 0 {
            39
        } else if i == 1 {
            -39
        } else {
            0
        };
        press_at(&mut *eng, b, cx + dx, cy);
    }
    let zou: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(zou[0], "走位很好", "off-center zouweihenhao: {zou:?}");

    // 3. Mid-word `set_layout` geometry change clears historical pixel coordinates so old
    //    portrait pixels are not reinterpreted against a new landscape/shifted key layout.
    eng.clear();
    let (yx, yy) = key_center(&portrait, b'y');
    for (i, &b) in b"mingyian".iter().enumerate() {
        let (cx, cy) = key_center(&portrait, b);
        press_at(
            &mut *eng,
            b,
            if i == 4 { yx - 43 } else { cx },
            if i == 4 { yy } else { cy },
        );
    }
    assert_eq!(eng.candidates(6)[0].text, "明天");

    // Shift layout to landscape-scale coordinates mid-word.
    let landscape = Layout {
        width: 2400,
        height: 600,
        keys: portrait
            .keys
            .iter()
            .map(|k| KeyRect {
                code: k.code,
                x: k.x * 2,
                y: k.y,
                width: k.width * 2,
                height: k.height,
            })
            .collect(),
    };
    eng.set_layout(&landscape);
    let after_resize: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    // Stale portrait border tap was cleared, so base Pass-1 parse is restored cleanly.
    assert_ne!(
        after_resize[0], "明天",
        "stale portrait tap survived set_layout geometry change: {after_resize:?}"
    );
}

#[test]
fn per_session_thumb_offset_bias_adapts_and_resets_on_layout_or_forget() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let tmp = TempDir::new("thumb_offset_bias");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());

    let portrait = make_qwerty_layout();
    eng.set_layout(&portrait);

    // Helper: type `fongzuo` with the first tap `f` landing at `fx - 4` (nearly dead-center on
    // `f`, where without thumb-offset adaptation the higher-unigram `工作` wins over `动作`).
    let probe_fongzuo = |e: &mut dyn Engine, layout: &Layout| -> Vec<String> {
        e.clear();
        let (fx, fy) = key_center(layout, b'f');
        for (i, &b) in b"fongzuo".iter().enumerate() {
            let (cx, cy) = key_center(layout, b);
            press_at(
                e,
                b,
                if i == 0 { fx - 4 } else { cx },
                if i == 0 { fy } else { cy },
            );
        }
        e.candidates(6).into_iter().map(|c| c.text).collect()
    };

    // Before adaptation: unbiased tap at `fx - 4` favors `工作`.
    let before = probe_fongzuo(&mut *eng, &portrait);
    assert_eq!(
        before[0], "工作",
        "expected unbiased fongzuo tap at fx-4 to favor 工作, got {before:?}"
    );

    // Commit 5 clean exact words with a consistent +0.20w (+22 px on 108 px key) rightward thumb offset.
    for word in ["nihao", "jintian", "mingtian", "zhongguo", "pengyou"] {
        eng.clear();
        for &b in word.as_bytes() {
            let (cx, cy) = key_center(&portrait, b);
            press_at(&mut *eng, b, cx + 22, cy);
        }
        eng.select_at(0);
        let _ = eng.take_commit();
    }

    // After adaptation: the same tap at `fx - 4` now reflects a user aiming ~0.24w to the left
    // (toward `d`) whose +0.20w rightward thumb bias landed on `f`, shifting top-1 to `动作`!
    let adapted = probe_fongzuo(&mut *eng, &portrait);
    assert_eq!(
        adapted[0], "动作",
        "expected +0.20w thumb-offset bias to shift fongzuo tap at fx-4 to 动作, got {adapted:?}"
    );

    // `forget()` must reset the in-memory thumb-offset EWMA back to (0, 0).
    eng.forget();
    let after_forget = probe_fongzuo(&mut *eng, &portrait);
    assert_eq!(
        after_forget[0], "工作",
        "expected forget() to reset thumb-offset bias back to 工作, got {after_forget:?}"
    );

    // Re-adapt, then verify `set_layout` geometry change also resets the bias.
    for word in ["nihao", "jintian", "mingtian", "zhongguo", "pengyou"] {
        eng.clear();
        for &b in word.as_bytes() {
            let (cx, cy) = key_center(&portrait, b);
            press_at(&mut *eng, b, cx + 22, cy);
        }
        eng.select_at(0);
        let _ = eng.take_commit();
    }
    assert_eq!(probe_fongzuo(&mut *eng, &portrait)[0], "动作");

    let resized = Layout {
        width: 1080,
        height: 480,
        keys: portrait
            .keys
            .iter()
            .map(|k| KeyRect {
                code: k.code,
                x: k.x,
                y: k.y + 10,
                width: k.width,
                height: k.height,
            })
            .collect(),
    };
    eng.set_layout(&resized);
    let after_layout = probe_fongzuo(&mut *eng, &resized);
    assert_eq!(
        after_layout[0], "工作",
        "expected set_layout geometry change to reset thumb bias back to 工作, got {after_layout:?}"
    );
}

#[test]
fn compositional_two_char_prefix_requires_two_single_syl_leading_words() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());
    let tmp = TempDir::new("comp_prefix2_boundary");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_path.to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());

    let query = |e: &mut dyn Engine, py: &str| -> Vec<String> {
        e.clear();
        for &b in py.as_bytes() {
            e.key(&Key::press(b as u32, 0));
        }
        e.candidates(16).into_iter().map(|c| c.text).collect()
    };

    // `woxiangchifan` starts with two 1-syllable words (`我` + `想` + `吃饭`), so `我想` is offered.
    let woxiang = query(&mut *eng, "woxiangchifan");
    assert!(
        woxiang.iter().any(|c| c == "我想"),
        "expected compositional prefix 我想 for woxiangchifan, got {woxiang:?}"
    );

    // `qiaokelidangao` (`巧克力` + `蛋糕`) and `aodaliyadaxue` (`澳大利亚` + `大学`) start with
    // multi-syllable words and must NOT synthesize broken fragments `巧克` or `澳大`.
    let qiaokeli = query(&mut *eng, "qiaokelidangao");
    assert!(
        !qiaokeli.iter().any(|c| c == "巧克"),
        "must not synthesize broken prefix 巧克 for qiaokelidangao, got {qiaokeli:?}"
    );
    let aodaliya = query(&mut *eng, "aodaliyadaxue");
    assert!(
        !aodaliya.iter().any(|c| c == "澳大"),
        "must not synthesize broken prefix 澳大 for aodaliyadaxue, got {aodaliya:?}"
    );
}

#[test]
fn no_multichar_after_single_char_in_expanded_list_touch_and_pc() {
    let real_path = real_zh_dict_path();
    assert!(real_path.exists());

    let inputs = [
        "jiangdaoli",
        "nihao",
        "zhongguo",
        "jintiantianqi",
        "woxiangchifan",
        "jiwuchuzhu",
        "jiwuchuzu",
        "nihaoma",
        "zhongguoren",
        "weijianwei",
        "cunkuanji",
        "ranqifei",
        "yazibibao",
        "chimeiwangliang",
        "puyang",
        "luguhu",
    ];
    let jiangdaoli_spam = [
        "降到里",
        "降到例",
        "降到离",
        "降到力",
        "降到理",
        "桨道理",
        "将倒立",
        "讲到里",
        "江道里",
    ];
    let rare_dict_targets = [
        ("jiwuchuzu", "吉屋出租"),
        ("yazibibao", "睚眦必报"),
        ("chimeiwangliang", "魑魅魍魉"),
        ("puyang", "濮阳"),
        ("luguhu", "泸沽湖"),
    ];

    for touch in [true, false] {
        let mut eng = make_pinyin(&PinyinPaths {
            dict_file: real_path.to_string_lossy().into_owned(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch,
        });
        assert!(eng.available());
        eng.apply_settings(
            &Settings {
                page_size: 6,
                fuzzy_pinyin: 0,
                emoji: Some(false),
                ..Settings::default()
            },
            false,
        );

        for input in inputs {
            eng.clear();
            type_str(&mut *eng, input);
            let cands = eng.candidates(128);
            assert!(!cands.is_empty(), "touch={touch} input={input} empty");

            let mut seen_single = false;
            let mut prev_len = cp_count(&cands[0].text);
            for (i, c) in cands.iter().enumerate() {
                let len = cp_count(&c.text);
                assert!(
                    len <= prev_len,
                    "touch={touch} {input} len rose at {i}: {} -> {}",
                    cands[i.saturating_sub(1)].text,
                    c.text
                );
                if len == 1 {
                    seen_single = true;
                } else if seen_single {
                    panic!(
                        "touch={touch} {input} multi-char '{}' at {i} after 1-char",
                        c.text
                    );
                }
                prev_len = len;
            }

            if input == "jiangdaoli" {
                assert_eq!(cands[0].text, "讲道理", "touch={touch} jiangdaoli top-1");
                for bad in jiangdaoli_spam {
                    assert!(
                        !cands.iter().any(|c| c.text == bad),
                        "touch={touch} jiangdaoli contained tail spam '{bad}'"
                    );
                }
            }
            if input == "jiwuchuzhu" {
                for expected in ["机务处", "机务", "吉", "寄"] {
                    assert!(
                        cands.iter().any(|c| c.text == expected),
                        "touch={touch} jiwuchuzhu missing '{expected}'"
                    );
                }
            }
            if let Some(&(_, target)) = rare_dict_targets.iter().find(|&&(py, _)| py == input) {
                let pos = cands
                    .iter()
                    .position(|c| c.text == target)
                    .unwrap_or_else(|| {
                        panic!("touch={touch} input={input} missing rare dict word '{target}'")
                    });
                let first_single = cands
                    .iter()
                    .position(|c| cp_count(&c.text) == 1)
                    .unwrap_or(cands.len());
                assert!(
                    pos < first_single,
                    "touch={touch} {input} '{target}' at {pos} after 1-char at {first_single}"
                );
            }
        }
    }
}

#[test]
fn store_compaction_same_second_disk_tombstone_wins() {
    let tmp = TempDir::new("store-same-sec-tombstone");
    let uc = tmp.path.join("user");
    fs::create_dir_all(&uc).unwrap();
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);

    let ts = 1765000100i64;
    let mut store_a = UserStore::new();
    store_a.init(
        uc.to_string_lossy().into_owned(),
        Some(dict.clone()),
        Some(Arc::new(move || ts)),
    );
    let mut store_b = UserStore::new();
    store_b.init(
        uc.to_string_lossy().into_owned(),
        Some(dict.clone()),
        Some(Arc::new(move || ts)),
    );

    store_a.learn("wo mei", "我没", true);
    store_b.reload();
    assert!(store_b.remove_learned("wo mei", "我没"));

    // Compaction on A sees B's same-second tombstone on disk and must let it win.
    store_a.save();
    assert!(store_a.lookup_exact("wo mei").is_empty());

    let mut store_c = UserStore::new();
    store_c.init(
        uc.to_string_lossy().into_owned(),
        Some(dict),
        Some(Arc::new(move || ts + 10)),
    );
    assert!(store_c.lookup_exact("wo mei").is_empty());
}

#[test]
fn lattice_rejects_input_exceeding_u16_max() {
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let mut lattice = PinyinLattice::new();
    lattice.init(Arc::new(dict), false);

    let huge = "a".repeat(u16::MAX as usize + 1);
    assert!(lattice.decode(&huge, None, 6, false, u32::MAX).is_empty());
    assert!(lattice
        .decode_corrections_with_context(&huge, &[], None, u32::MAX, 6)
        .is_empty());
    let huge_digits = "2".repeat(u16::MAX as usize + 1);
    assert!(lattice
        .decode_nine_key(&huge_digits, &[], None, 6, false, u32::MAX)
        .candidates
        .is_empty());
}

#[test]
fn store_same_second_learn_seq_tiebreaker_and_newer_synced_wins() {
    let tmp = TempDir::new("store-learn-seq");
    let uc = tmp.path.join("user");
    let dev_dir = uc.join("sync/phone");
    fs::create_dir_all(&dev_dir).unwrap();
    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(make_standard_test_dict()));
    let dict = Arc::new(dict);

    let ts = 1765000100i64;
    let mut store = UserStore::new();
    store.init(
        uc.to_string_lossy().into_owned(),
        Some(dict.clone()),
        Some(Arc::new(move || ts)),
    );

    // Same-second picks: the newer learn ("是实") ranks ahead of the earlier pick ("事实").
    store.learn("shi shi", "事实", true);
    store.learn("shi shi", "是实", true);
    let m = store.lookup_exact("shi shi");
    assert_eq!(m[0].text, "是实");
    assert_eq!(m[1].text, "事实");
    assert!(m[0].seq > m[1].seq);

    // Re-learning the earlier pick in the same second gives it a higher seq and puts it first.
    store.learn("shi shi", "事实", true);
    let m = store.lookup_exact("shi shi");
    assert_eq!(m[0].text, "事实");
    assert_eq!(m[1].text, "是实");

    // In-process reload preserves same-second seq ordering for unchanged local entries.
    store.reload();
    let m = store.lookup_exact("shi shi");
    assert_eq!(m[0].text, "事实");
    assert_eq!(m[1].text, "是实");
    assert!(m[0].seq > m[1].seq);

    // A strictly newer cross-device entry (seq == 0) beats older local entries even with more commits.
    store.learn("shi shi", "事实", true);
    store.save();
    fs::write(
        dev_dir.join("zh_learned.txt"),
        format!("# SebType zh_learned 1\nshi shi\t试事\t1\t{}\t0\n", ts + 1),
    )
    .unwrap();
    let mut reloaded = UserStore::new();
    reloaded.init(
        uc.to_string_lossy().into_owned(),
        Some(dict),
        Some(Arc::new(move || ts + 5)),
    );
    let m = reloaded.lookup_exact("shi shi");
    assert_eq!(m[0].text, "试事");
    assert_eq!(m[0].seq, 0);
}

#[test]
fn ambiguous_split_learned_pinning_respects_context_bigram_and_partial_prefix_order() {
    let tmp = TempDir::new("split-962-base");
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_zh_dict_path().to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(eng.available());
    let s = Settings {
        page_size: 6,
        emoji: Some(false),
        ..Settings::default()
    };
    eng.apply_settings(&s, true);

    eng.learn("yu e", "余额");

    // Empty context preserves normal learned recall.
    eng.clear();
    eng.set_context("", "", false);
    type_str(&mut *eng, "yue");
    let empty_cands = eng.candidates(16);
    assert_eq!(empty_cands[0].text, "余额");

    // Finance context keeps `余额` first.
    eng.clear();
    eng.set_context("账户", "", false);
    type_str(&mut *eng, "yue");
    let fin_cands = eng.candidates(16);
    assert_eq!(fin_cands[0].text, "余额");

    // Strong month context bigram (`这个`, `下个`) lets `月` lead ahead of learned `余额`
    // while keeping `余额` immediately reachable and partial prefixes strictly after full-span.
    for ctx in ["这个", "下个"] {
        eng.clear();
        eng.set_context(ctx, "", false);
        type_str(&mut *eng, "yue");
        let cands = eng.candidates(256);
        assert_eq!(
            cands[0].text,
            "月",
            "base engine ctx={ctx} yue: {:?}",
            cands.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
        );
        assert_eq!(
            cands[1].text,
            "余额",
            "learned 余额 should sit at #2 for ctx={ctx}: {:?}",
            cands.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
        );
        let mut saw_full = false;
        let mut saw_partial = false;
        for c in &cands {
            if c.partial {
                saw_partial = true;
            } else if c.text.chars().all(sebtype_pinyin::is_han) {
                assert!(
                    !saw_partial,
                    "full-span '{}' appeared after partial prefix for ctx={ctx}",
                    c.text
                );
                saw_full = true;
            }
        }
        assert!(
            saw_full && saw_partial,
            "expected both full-span and partial candidates on yue ctx={ctx}"
        );
    }

    // 9-key (`983`) deferral: learned `余额` stays #1 on empty/`账户`, yields #1 to `月` under `下个`/`这个`.
    eng.set_keys(Keys::NineKey, false);
    eng.clear();
    eng.set_context("", "", false);
    type_str(&mut *eng, "983");
    assert_eq!(eng.candidates(12)[0].text, "余额", "9-key empty 983");
    eng.clear();
    eng.set_context("账户", "", false);
    type_str(&mut *eng, "983");
    assert_eq!(eng.candidates(12)[0].text, "余额", "9-key finance 983");
    for ctx in ["这个", "下个"] {
        eng.clear();
        eng.set_context(ctx, "", false);
        type_str(&mut *eng, "983");
        let cands = eng.candidates(12);
        assert_eq!(
            cands[0].text,
            "月",
            "9-key base ctx={ctx} 983: {:?}",
            cands.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
        );
        assert_eq!(
            cands[1].text,
            "余额",
            "9-key base ctx={ctx} 983 deferred learned at #2: {:?}",
            cands.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    // Both-learned (`余额` + `月`) under `下个`: `月` still qualifies as rival and leads on both QWERTY & 9-key.
    eng.learn("yue", "月");
    eng.set_keys(Keys::Letters, false);
    eng.clear();
    eng.set_context("下个", "", false);
    type_str(&mut *eng, "yue");
    let both_qwerty = eng.candidates(12);
    assert_eq!(
        both_qwerty[0].text,
        "月",
        "both-learned QWERTY 下个 yue: {:?}",
        both_qwerty
            .iter()
            .take(6)
            .map(|c| &c.text)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        both_qwerty[1].text, "余额",
        "both-learned QWERTY 下个 yue #2"
    );

    eng.set_keys(Keys::NineKey, false);
    eng.clear();
    eng.set_context("下个", "", false);
    type_str(&mut *eng, "983");
    let both_nk = eng.candidates(12);
    assert_eq!(
        both_nk[0].text,
        "月",
        "both-learned 9-key 下个 983: {:?}",
        both_nk.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
    );
    assert_eq!(both_nk[1].text, "余额", "both-learned 9-key 下个 983 #2");
}

#[test]
fn ambiguous_split_multisyl_deferral_and_qwerty_my_word_pinning() {
    // 1. Multi-syllable `!is_common_single_syl` deferral (`xianshi`: learned `西安市` vs `显示`)
    //    using a deterministic MiniDict with a strong bigram `屏幕 -> 显示`.
    let mut b = MiniDictBuilder::new();
    let pingmu = b.add_word("屏幕", &["ping", "mu"], -6.0);
    let xianshi = b.add_word("显示", &["xian", "shi"], -6.5);
    let _xianshi_city = b.add_word("西安市", &["xi", "an", "shi"], -10.5);
    b.add_char("先", &["xian"], -5.5);
    b.add_char("西", &["xi"], -6.0);
    b.add_char("安", &["an"], -6.0);
    b.add_char("市", &["shi"], -6.0);
    b.add_bigram(pingmu, xianshi, -2.0);
    let tmp_multi = TempDir::new("split-962-multisyl");
    let dict_path = write_dict_file(&tmp_multi.path, &b.build(), 0);
    let mut eng_m = make_pinyin(&PinyinPaths {
        dict_file: dict_path,
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp_multi.path.join("user").to_string_lossy().into_owned(),
        touch: true,
    });
    eng_m.apply_settings(
        &Settings {
            emoji: Some(false),
            ..Settings::default()
        },
        true,
    );
    eng_m.learn("xi an shi", "西安市");

    // Empty context keeps learned `西安市` at #1.
    eng_m.clear();
    eng_m.set_context("", "", false);
    type_str(&mut *eng_m, "xianshi");
    assert_eq!(eng_m.candidates(8)[0].text, "西安市");

    // Strong bigram context `屏幕` defers learned `西安市` to #2 so `显示` leads at #1,
    // and both full-span and partial candidates preserve strict full-before-partial order.
    eng_m.clear();
    eng_m.set_context("屏幕", "", false);
    type_str(&mut *eng_m, "xianshi");
    let cands_m = eng_m.candidates(16);
    assert_eq!(
        cands_m[0].text,
        "显示",
        "multisyl deferral xianshi: {:?}",
        cands_m.iter().map(|c| &c.text).collect::<Vec<_>>()
    );
    assert_eq!(cands_m[1].text, "西安市", "multisyl deferred learned at #2");
    let mut saw_full = false;
    let mut saw_partial = false;
    for c in &cands_m {
        if c.partial {
            saw_partial = true;
        } else {
            assert!(
                !saw_partial,
                "full-span '{}' appeared after partial prefix",
                c.text
            );
            saw_full = true;
        }
    }
    assert!(
        saw_full && saw_partial,
        "expected both full-span and partial candidates on xianshi"
    );

    // 2. QWERTY explicit My Word (`zh_my_words.tsv`) stays pinned on ambiguous split `yue`
    //    even under strong month bigram context (`下个` / `这个`).
    let tmp_my = TempDir::new("split-962-myword");
    let my_user = tmp_my.path.join("user");
    fs::create_dir_all(&my_user).unwrap();
    fs::write(my_user.join("zh_my_words.tsv"), "余额\tyu e\t5000\n").unwrap();
    let mut eng_my = make_pinyin(&PinyinPaths {
        dict_file: real_zh_dict_path().to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: my_user.to_string_lossy().into_owned(),
        touch: true,
    });
    assert!(eng_my.available());
    eng_my.apply_settings(
        &Settings {
            emoji: Some(false),
            ..Settings::default()
        },
        true,
    );
    for ctx in ["", "下个", "这个"] {
        eng_my.clear();
        eng_my.set_context(ctx, "", false);
        type_str(&mut *eng_my, "yue");
        let cands = eng_my.candidates(8);
        assert_eq!(
            cands[0].text,
            "余额",
            "QWERTY My Word must remain pinned for ctx={ctx}: {:?}",
            cands.iter().take(4).map(|c| &c.text).collect::<Vec<_>>()
        );
    }
}
