// SebType Wubi 86 unit tests: ported 1:1 from core/test/wubi_test.cpp plus real data/wubi/wb86.dict tests.
// Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sebtype_core::{
    keysym, modifier, Candidate, Core, Engine, Field, Key, Lang, Preedit, RecentContext, Segment,
    Settings, TimePoint,
};
use sebtype_wubi::{
    code_length, crc32, is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, make_wubi,
    pack_code, unpack_code, WubiDict, WubiPaths, WubiStore, FLAG_PHRASE, FLAG_SINGLE_CHAR,
    FLAG_SYMBOL,
};

const K_BACKSPACE: u32 = keysym::BACK_SPACE;
const K_RETURN: u32 = keysym::RETURN;
const K_ESCAPE: u32 = keysym::ESCAPE;
const K_CAPS_LOCK: u32 = keysym::CAPS_LOCK;
const K_DELETE: u32 = keysym::DELETE;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sebtype-wubi-rs-test-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn type_str(e: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        e.key(&Key::press(b as u32, 0));
    }
}

fn write_temp_file(dir: &Path, name: &str, bytes: &[u8]) -> String {
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    fs::write(&p, bytes).unwrap();
    p.to_string_lossy().into_owned()
}

/// Builds a valid SBWB v1 binary dictionary completely in-process.
#[derive(Default)]
struct MiniWubiDictBuilder {
    entries: Vec<(u32, u32, String, String, u16)>,
    rank_per_code: BTreeMap<String, u32>,
    s2t_chars: Vec<(u32, u32)>,
    t2s_chars: Vec<(u32, u32)>,
    s2t_phrases: Vec<(String, String)>,
    t2s_phrases: Vec<(String, String)>,
}

impl MiniWubiDictBuilder {
    fn add(&mut self, code: &str, text: &str, freq: u16) {
        let rank = self.rank_per_code.entry(code.to_owned()).or_insert(0);
        let r = *rank;
        *rank += 1;
        self.entries
            .push((pack_code(code), r, code.to_owned(), text.to_owned(), freq));
    }

    fn add_s2t_char(&mut self, s: &str, t: &str) {
        self.s2t_chars.push((
            s.chars().next().unwrap() as u32,
            t.chars().next().unwrap() as u32,
        ));
    }

    fn add_t2s_char(&mut self, t: &str, s: &str) {
        self.t2s_chars.push((
            t.chars().next().unwrap() as u32,
            s.chars().next().unwrap() as u32,
        ));
    }

    fn add_s2t_phrase(&mut self, s: &str, t: &str) {
        self.s2t_phrases.push((s.to_owned(), t.to_owned()));
    }

    fn add_t2s_phrase(&mut self, t: &str, s: &str) {
        self.t2s_phrases.push((t.to_owned(), s.to_owned()));
    }

    fn build(&mut self) -> Vec<u8> {
        let align8 = |buf: &mut Vec<u8>| {
            while !buf.len().is_multiple_of(8) {
                buf.push(0);
            }
        };

        let mut sorted = self.entries.clone();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut str_pool = Vec::<u8>::new();
        let mut intern: BTreeMap<String, (u32, u8)> = BTreeMap::new();
        #[derive(Clone, Copy)]
        struct RevRec {
            short_len: u8,
            short_rank: u32,
            short_key: u32,
            full_len: u8,
            full_rank: u32,
            full_key: u32,
        }
        let mut rev_map: BTreeMap<String, RevRec> = BTreeMap::new();
        let mut wb_entries = Vec::<u8>::with_capacity(sorted.len() * 12);

        for (key, rank, code, text, freq) in &sorted {
            let (off, len) = *intern.entry(text.clone()).or_insert_with(|| {
                let o = str_pool.len() as u32;
                let l = text.len() as u8;
                str_pool.extend_from_slice(text.as_bytes());
                (o, l)
            });
            let flags = if is_all_han(text) {
                if text.chars().count() == 1 {
                    FLAG_SINGLE_CHAR
                } else {
                    FLAG_PHRASE
                }
            } else {
                FLAG_SYMBOL
            };
            wb_entries.extend_from_slice(&key.to_le_bytes());
            wb_entries.extend_from_slice(&off.to_le_bytes());
            wb_entries.extend_from_slice(&freq.to_le_bytes());
            wb_entries.push(len);
            wb_entries.push(flags);

            let clen = code.len() as u8;
            match rev_map.get_mut(text) {
                None => {
                    rev_map.insert(
                        text.clone(),
                        RevRec {
                            short_len: clen,
                            short_rank: *rank,
                            short_key: *key,
                            full_len: clen,
                            full_rank: *rank,
                            full_key: *key,
                        },
                    );
                }
                Some(r) => {
                    if (clen, *rank, *key) < (r.short_len, r.short_rank, r.short_key) {
                        r.short_len = clen;
                        r.short_rank = *rank;
                        r.short_key = *key;
                    }
                    if clen > r.full_len
                        || (clen == r.full_len && (*rank, *key) < (r.full_rank, r.full_key))
                    {
                        r.full_len = clen;
                        r.full_rank = *rank;
                        r.full_key = *key;
                    }
                }
            }
        }

        // ENTR
        let mut entr_sec = Vec::new();
        entr_sec.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
        entr_sec.extend_from_slice(&(str_pool.len() as u32).to_le_bytes());
        entr_sec.extend_from_slice(&0u32.to_le_bytes());
        entr_sec.extend_from_slice(&0u32.to_le_bytes());
        entr_sec.extend_from_slice(&wb_entries);
        entr_sec.extend_from_slice(&str_pool);

        // REVX
        let mut rev_sec = Vec::new();
        rev_sec.extend_from_slice(&(rev_map.len() as u32).to_le_bytes());
        rev_sec.extend_from_slice(&[0u8; 12]);
        for (text, r) in &rev_map {
            let (off, len) = intern[text];
            rev_sec.extend_from_slice(&off.to_le_bytes());
            rev_sec.extend_from_slice(&r.short_key.to_le_bytes());
            rev_sec.extend_from_slice(&r.full_key.to_le_bytes());
            rev_sec.push(len);
            rev_sec.extend_from_slice(&[0u8; 3]);
        }

        // CONV
        self.s2t_chars.sort();
        self.t2s_chars.sort();
        self.s2t_phrases.sort();
        self.t2s_phrases.sort();
        let mut conv_pool = Vec::<u8>::new();
        let mut intern_conv = |s: &str| -> (u32, u16) {
            let off = conv_pool.len() as u32;
            conv_pool.extend_from_slice(s.as_bytes());
            (off, s.len() as u16)
        };
        let mut s2t_p = Vec::new();
        let mut t2s_p = Vec::new();
        let mut s2t_max = 0u32;
        let mut t2s_max = 0u32;
        for (k, v) in &self.s2t_phrases {
            let (ko, kl) = intern_conv(k);
            let (vo, vl) = intern_conv(v);
            s2t_max = s2t_max.max(kl as u32);
            s2t_p.push((ko, vo, kl, vl));
        }
        for (k, v) in &self.t2s_phrases {
            let (ko, kl) = intern_conv(k);
            let (vo, vl) = intern_conv(v);
            t2s_max = t2s_max.max(kl as u32);
            t2s_p.push((ko, vo, kl, vl));
        }
        let mut conv_sec = Vec::new();
        conv_sec.extend_from_slice(&(self.s2t_chars.len() as u32).to_le_bytes());
        conv_sec.extend_from_slice(&(s2t_p.len() as u32).to_le_bytes());
        conv_sec.extend_from_slice(&(self.t2s_chars.len() as u32).to_le_bytes());
        conv_sec.extend_from_slice(&(t2s_p.len() as u32).to_le_bytes());
        conv_sec.extend_from_slice(&s2t_max.to_le_bytes());
        conv_sec.extend_from_slice(&t2s_max.to_le_bytes());
        conv_sec.extend_from_slice(&(conv_pool.len() as u32).to_le_bytes());
        conv_sec.extend_from_slice(&0u32.to_le_bytes());
        for &(s, d) in &self.s2t_chars {
            conv_sec.extend_from_slice(&s.to_le_bytes());
            conv_sec.extend_from_slice(&d.to_le_bytes());
        }
        for &(s, d) in &self.t2s_chars {
            conv_sec.extend_from_slice(&s.to_le_bytes());
            conv_sec.extend_from_slice(&d.to_le_bytes());
        }
        for (ko, vo, kl, vl) in &s2t_p {
            conv_sec.extend_from_slice(&ko.to_le_bytes());
            conv_sec.extend_from_slice(&vo.to_le_bytes());
            conv_sec.extend_from_slice(&kl.to_le_bytes());
            conv_sec.extend_from_slice(&vl.to_le_bytes());
        }
        for (ko, vo, kl, vl) in &t2s_p {
            conv_sec.extend_from_slice(&ko.to_le_bytes());
            conv_sec.extend_from_slice(&vo.to_le_bytes());
            conv_sec.extend_from_slice(&kl.to_le_bytes());
            conv_sec.extend_from_slice(&vl.to_le_bytes());
        }
        conv_sec.extend_from_slice(&conv_pool);

        let secs: [(&[u8; 4], Vec<u8>, u32); 3] = [
            (b"ENTR", entr_sec, sorted.len() as u32),
            (b"REVX", rev_sec, rev_map.len() as u32),
            (
                b"CONV",
                conv_sec,
                (self.s2t_chars.len() + s2t_p.len()) as u32,
            ),
        ];

        let mut body = vec![0u8; secs.len() * 16];
        align8(&mut body);
        let mut descs = Vec::new();
        for (tag, data, count) in &secs {
            align8(&mut body);
            let offset = (24 + body.len()) as u32;
            let size = data.len() as u32;
            descs.push((*tag, offset, size, *count));
            body.extend_from_slice(data);
        }
        align8(&mut body);
        for (i, (tag, off, sz, cnt)) in descs.iter().enumerate() {
            let p = i * 16;
            body[p..p + 4].copy_from_slice(*tag);
            body[p + 4..p + 8].copy_from_slice(&off.to_le_bytes());
            body[p + 8..p + 12].copy_from_slice(&sz.to_le_bytes());
            body[p + 12..p + 16].copy_from_slice(&cnt.to_le_bytes());
        }

        let file_size = (24 + body.len()) as u32;
        let checksum = crc32(&body);
        let mut out = Vec::with_capacity(file_size as usize);
        out.extend_from_slice(b"SBWB");
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(&(secs.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }
}

fn make_standard_wubi_fixture() -> MiniWubiDictBuilder {
    let mut b = MiniWubiDictBuilder::default();
    b.add("g", "一", 60000);
    b.add("g", "王", 45000);
    b.add("g", "于", 30000);
    b.add("a", "工", 50000);
    b.add("a", "戈", 20000);
    b.add("w", "人", 58000);
    b.add("w", "八", 35000);
    b.add("k", "中", 59000);
    b.add("l", "国", 57000);
    b.add("v", "发", 48000);
    b.add("v", "女", 40000);
    b.add("v", "好", 55000);

    b.add("gg", "五", 50000);
    b.add("tt", "笔", 42000);
    b.add("wq", "你", 56000);
    b.add("ww", "从", 44000);
    b.add("vb", "好", 55000);
    b.add("kh", "中", 59000);
    b.add("ni", "快", 46000);
    b.add("hao", "虚", 40000);

    b.add("aaa", "工", 50000);
    b.add("aab", "式", 35000);
    b.add("ggg", "王", 45000);
    b.add("ggl", "一", 60000);
    b.add("khl", "盅", 8000);
    b.add("wqi", "你", 56000);
    b.add("vbg", "好", 55000);
    b.add("khk", "中", 59000);
    b.add("lgy", "国", 57000);

    b.add("aaaa", "工", 50000);
    b.add("ggll", "一", 60000);
    b.add("gggg", "王", 45000);
    b.add("gghg", "五", 50000);
    b.add("ttfn", "笔", 42000);
    b.add("wqiy", "你", 56000);
    b.add("lgyi", "国", 57000);
    b.add("pfjf", "赛", 30000);
    b.add("fgef", "博", 30000);
    b.add("rsh", "打", 42000);
    b.add("pbf", "字", 45000);

    b.add("ggtt", "五笔", 52000);
    b.add("ggtt", "来来往往", 25000);
    b.add("ggtt", "开玩笑", 20000);
    b.add("ggte", "一般", 54000);
    b.add("ggtg", "一生", 48000);

    b.add("khlg", "中国", 62000);
    b.add("khlg", "跨国", 32000);
    b.add("khlg", "跑车", 28000);
    b.add("khlc", "中辍", 3000);

    b.add("wqvb", "你好", 58000);
    b.add("wqvb", "您好", 36000);

    b.add("ltif", "输入法", 46000);
    b.add("uxyi", "北京", 55000);

    b.add("wage", "代表", 48000);
    b.add("tayi", "长", 50000);
    b.add("wang", "佢", 15000);
    b.add("beij", "阴湿", 12000);
    b.add("inih", "声波", 20000);
    b.add("tbei", "临阵脱逃", 20000);

    b.add_s2t_char("国", "國");
    b.add_t2s_char("國", "国");
    b.add_s2t_char("笔", "筆");
    b.add_t2s_char("筆", "笔");
    b.add_s2t_char("发", "發");
    b.add_t2s_char("發", "发");
    b.add_s2t_phrase("输入法", "輸入法");
    b.add_t2s_phrase("輸入法", "输入法");
    b.add_s2t_char("后", "後");
    b.add_s2t_phrase("皇后", "皇后");
    b
}

struct FakePinyinEngine {
    raw: String,
    locked_prefix: String,
    remaining_after_partial: String,
    last_context: String,
    table: BTreeMap<String, Vec<String>>,
    preedits: BTreeMap<String, String>,
}

impl FakePinyinEngine {
    fn new() -> Self {
        let mut table: BTreeMap<String, Vec<String>> = BTreeMap::new();
        table.insert("ni".into(), vec!["你".into(), "尼".into()]);
        table.insert("hao".into(), vec!["好".into(), "号".into()]);
        table.insert(
            "nihao".into(),
            vec!["你好".into(), "拟好".into(), "你".into()],
        );
        table.insert("zhong".into(), vec!["中".into(), "种".into(), "重".into()]);
        table.insert("zhongguo".into(), vec!["中国".into(), "忠国".into()]);
        table.insert("wubi".into(), vec!["五笔".into(), "无比".into()]);
        table.insert("beijing".into(), vec!["北京".into(), "背景".into()]);
        table.insert("zuo".into(), vec!["做".into(), "作".into(), "坐".into()]);
        table.insert("zhao".into(), vec!["找".into(), "照".into(), "招".into()]);
        table.insert("gushi".into(), vec!["股市".into(), "故事".into()]);
        table.insert("wage".into(), vec!["瓦格".into()]);
        table.insert("wager".into(), vec!["瓦个人".into()]);
        table.insert("tayi".into(), vec!["他一".into()]);
        table.insert("tayig".into(), vec!["他一个".into()]);
        let wang = [
            "王", "网", "忘", "望", "往", "旺", "亡", "妄", "汪", "枉", "惘", "魍", "辋", "迋",
            "尩", "尫", "彺", "暀", "朢", "棢", "瀇", "焹", "盳", "罓", "莣", "菵", "蚟", "蛧",
            "蝄", "誷",
        ];
        table.insert(
            "wang".into(),
            wang.iter().map(|s| (*s).to_owned()).collect(),
        );

        let mut preedits = BTreeMap::new();
        preedits.insert("nihao".into(), "ni hao".into());
        preedits.insert("zhongguo".into(), "zhong guo".into());
        preedits.insert("beijing".into(), "bei jing".into());

        Self {
            raw: String::new(),
            locked_prefix: String::new(),
            remaining_after_partial: String::new(),
            last_context: String::new(),
            table,
            preedits,
        }
    }
}

impl Engine for FakePinyinEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        if (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            self.raw.push(k.sym as u8 as char);
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        String::new()
    }

    fn preedit(&mut self) -> Preedit {
        let mut p = Preedit::default();
        if !self.locked_prefix.is_empty() && !self.remaining_after_partial.is_empty() {
            p.segments
                .push(Segment::new(self.locked_prefix.clone(), true, false));
            p.segments.push(Segment::new(
                self.remaining_after_partial.clone(),
                true,
                true,
            ));
            return p;
        }
        if !self.raw.is_empty() {
            let shown = self
                .preedits
                .get(&self.raw)
                .cloned()
                .unwrap_or_else(|| self.raw.clone());
            p.segments.push(Segment::new(shown, true, true));
        }
        p
    }

    fn composing(&mut self) -> bool {
        !self.raw.is_empty() || !self.remaining_after_partial.is_empty()
    }

    fn flush(&mut self) {
        self.clear();
    }

    fn clear(&mut self) {
        self.raw.clear();
        self.locked_prefix.clear();
        self.remaining_after_partial.clear();
    }

    fn latin(&mut self) -> bool {
        false
    }

    fn set_latin(&mut self, _on: bool) {}

    fn alternate(&mut self) -> bool {
        false
    }

    fn set_alternate(&mut self, _on: bool) {}

    fn set_context(&mut self, before: &str, _after: &str, _selection: bool) {
        self.last_context = before.to_owned();
    }

    fn select_at(&mut self, index: i32) {
        let cands = self.candidates(index + 1);
        if index >= 0 && (index as usize) < cands.len() {
            let text = &cands[index as usize].text;
            if self.raw == "nihao" && text == "你" {
                self.locked_prefix = "你".into();
                self.remaining_after_partial = "hao".into();
                self.raw.clear();
                return;
            }
        }
        self.clear();
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let mut out = Vec::new();
        let Some(items) = self.table.get(&self.raw) else {
            return out;
        };
        let mut items = items.clone();
        if self.raw == "gushi" && self.last_context.ends_with("讲") && items.len() >= 2 {
            items.swap(0, 1);
        }
        for s in items.into_iter().take(max.max(0) as usize) {
            out.push(Candidate::new(s));
        }
        out
    }
}

fn setup_fixture(name: &str) -> (TempDir, String) {
    let dir = TempDir::new(name);
    let dict_path = write_temp_file(
        dir.path(),
        "wb86.dict",
        &make_standard_wubi_fixture().build(),
    );
    (dir, dict_path)
}

#[test]
fn code_packing_and_monotonicity() {
    assert!(is_valid_wubi_code("a"));
    assert!(is_valid_wubi_code("ggtt"));
    assert!(!is_valid_wubi_code(""));
    assert!(!is_valid_wubi_code("z"));
    assert!(!is_valid_wubi_code("ggtta"));
    assert!(is_valid_wubi_pattern("wz"));
    assert!(is_valid_wubi_pattern("zgg"));

    assert!(pack_code("a") < pack_code("aa"));
    assert!(pack_code("aa") < pack_code("aaa"));
    assert!(pack_code("aaa") < pack_code("aaaa"));
    assert!(pack_code("aaaa") < pack_code("ab"));
    assert!(pack_code("ayyy") < pack_code("b"));

    assert_eq!(unpack_code(pack_code("g")), "g");
    assert_eq!(unpack_code(pack_code("ggtt")), "ggtt");
    assert_eq!(code_length(pack_code("g")), 1);
    assert_eq!(code_length(pack_code("wq")), 2);
    assert_eq!(code_length(pack_code("khl")), 3);
    assert_eq!(code_length(pack_code("ggtt")), 4);
}

#[test]
fn dict_exact_prefix_wildcard_reverse_encode_and_conv() {
    let (dir, dict_path) = setup_fixture("dict_ops");
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&dict_path, 0, 0));
    assert!(dict.verify_checksum());

    let g = dict.lookup_exact("g", 64);
    assert!(g.len() >= 2);
    assert_eq!(g[0].text, "一");
    assert_eq!(g[1].text, "王");

    let ggtt = dict.lookup_exact("ggtt", 64);
    assert_eq!(ggtt.len(), 3);
    assert_eq!(ggtt[0].text, "五笔");
    assert_eq!(ggtt[1].text, "来来往往");
    assert_eq!(ggtt[2].text, "开玩笑");

    let khl_pref = dict.lookup_prefix("khl", 32);
    assert!(!khl_pref.is_empty());
    assert_eq!(khl_pref[0].text, "中国");
    assert_eq!(unpack_code(khl_pref[0].code_key), "khlg");

    let wz = dict.lookup_wildcard("wz", 64);
    assert!(wz.len() >= 2);
    assert_eq!(wz[0].text, "你");
    assert_eq!(unpack_code(wz[0].code_key), "wq");
    assert_eq!(wz[1].text, "从");
    assert_eq!(unpack_code(wz[1].code_key), "ww");

    let ggtz = dict.lookup_wildcard("ggtz", 64);
    assert!(ggtz.len() >= 3);
    assert!(ggtz.iter().any(|m| m.text == "五笔"));

    let zgg = dict.lookup_wildcard("zgg", 64);
    assert!(!zgg.is_empty());
    assert_eq!(zgg[0].text, "王");
    assert_eq!(unpack_code(zgg[0].code_key), "ggg");

    let rev_ni = dict.lookup_reverse("你").unwrap();
    assert_eq!(rev_ni.short_code, "wq");
    assert_eq!(rev_ni.full_code, "wqiy");

    let rev_wb = dict.lookup_reverse("五笔").unwrap();
    assert_eq!(rev_wb.short_code, "ggtt");

    assert_eq!(dict.encode_phrase("五笔"), "ggtt");
    assert_eq!(dict.encode_phrase("赛博打字"), "pfrp");
    assert_eq!(dict.encode_phrase("你好国"), "wvlg");

    assert_eq!(dict.to_traditional("中国五笔输入法"), "中國五筆輸入法");
    assert_eq!(dict.to_simplified("中國五筆輸入法"), "中国五笔输入法");
    assert_eq!(dict.to_traditional("以后"), "以後");
    assert_eq!(dict.to_traditional("皇后"), "皇后");

    let mut bad_magic = make_standard_wubi_fixture().build();
    bad_magic[0] = b'X';
    let mut bad_dict = WubiDict::new();
    assert!(!bad_dict.open_buffer(bad_magic));

    let mut bad_crc = make_standard_wubi_fixture().build();
    *bad_crc.last_mut().unwrap() ^= 0xff;
    let mut bad_crc_dict = WubiDict::new();
    assert!(!bad_crc_dict.open_buffer(bad_crc));

    // Unaligned sub-file mmap (offset = 3)
    let raw = make_standard_wubi_fixture().build();
    let mut padded = vec![0xaa; 3];
    padded.extend_from_slice(&raw);
    let container_path = write_temp_file(dir.path(), "container.bin", &padded);
    let mut sub_dict = WubiDict::new();
    assert!(sub_dict.open_file(&container_path, 3, raw.len() as i64));
    assert!(sub_dict.verify_checksum());
    assert_eq!(sub_dict.lookup_exact("g", 64)[0].text, "一");
}

#[test]
fn single_char_phrase_lookup_and_basic_editing() {
    let (dir, dict_path) = setup_fixture("basic_editing");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });
    assert!(e.available());

    type_str(&mut *e, "g");
    assert!(e.composing());
    assert_eq!(e.preedit().text(), "g");
    let cands = e.candidates(5);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "一");
    assert_eq!(cands[1].text, "王");

    e.key(&Key::press(b'2' as u32, 0));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "王");

    type_str(&mut *e, "ggtt");
    assert!(e.composing());
    let cands = e.candidates(5);
    assert_eq!(cands.len(), 3);
    assert_eq!(cands[0].text, "五笔");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "五笔");

    type_str(&mut *e, "gg");
    e.key(&Key::press(K_RETURN, 0));
    assert_eq!(e.take_commit(), "gg");
    assert!(!e.composing());

    type_str(&mut *e, "khl");
    e.key(&Key::press(K_ESCAPE, 0));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "");

    type_str(&mut *e, "khlg");
    e.key(&Key::press(b'[' as u32, 0));
    assert_eq!(e.take_commit(), "中");
    type_str(&mut *e, "khlg");
    e.key(&Key::press(b']' as u32, 0));
    assert_eq!(e.take_commit(), "国");

    e.set_alternate(true);
    type_str(&mut *e, "khlg");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "中國");
    e.set_alternate(false);

    assert!(e.key(&Key::press(b',' as u32, 0)));
    assert_eq!(e.take_commit(), "，");
    assert!(!e.key(&Key::press(b'3' as u32, 0)));
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(e.take_commit(), ".");

    type_str(&mut *e, "kh");
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "中‘");

    type_str(&mut *e, "abcd");
    assert!(e.composing());
    assert!(e.candidates(5).is_empty());
    e.key(&Key::press(b'g' as u32, 0));
    assert!(e.composing());
    assert_eq!(e.input(), "g");
    assert_eq!(e.candidates(2)[0].text, "一");
    e.clear();
}

#[test]
fn fixed_code_order_preserved_across_picks() {
    let (dir, dict_path) = setup_fixture("fixed_order");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });

    type_str(&mut *e, "g");
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "王");

    type_str(&mut *e, "g");
    let cands = e.candidates(3);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "一");
    assert_eq!(cands[1].text, "王");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "一");

    type_str(&mut *e, "ggtt");
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "来来往往");

    type_str(&mut *e, "ggtt");
    let cands = e.candidates(3);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "五笔");
    assert_eq!(cands[1].text, "来来往往");
}

#[test]
fn fourth_key_unique_auto_commit_and_fifth_key_commit_continue() {
    let (dir, dict_path) = setup_fixture("auto_commit");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });

    type_str(&mut *e, "lti");
    assert!(e.composing());
    assert_eq!(e.take_commit(), "");
    e.key(&Key::press(b'f' as u32, 0));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "输入法");

    type_str(&mut *e, "ggtt");
    assert!(e.composing());
    assert_eq!(e.take_commit(), "");
    e.key(&Key::press(b'k' as u32, 0));
    assert_eq!(e.take_commit(), "五笔");
    assert!(e.composing());
    assert_eq!(e.input(), "k");
    type_str(&mut *e, "hlg");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "中国");
    assert!(!e.composing());
}

#[test]
fn z_universal_wildcard_and_hints() {
    let (dir, dict_path) = setup_fixture("z_wildcard");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path.clone(),
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });

    type_str(&mut *e, "z");
    assert!(e.composing());
    assert!(!e.aux().is_empty());
    assert!(e.candidates(5).is_empty());
    e.key(&Key::press(b' ' as u32, 0));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "");

    type_str(&mut *e, "wz");
    let cands = e.candidates(10);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "你");
    assert_eq!(cands[0].comment, "wq");
    assert_eq!(cands[1].text, "从");
    assert_eq!(cands[1].comment, "ww");
    e.clear();

    type_str(&mut *e, "aaz");
    let cands = e.candidates(10);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "工");
    assert_eq!(cands[0].comment, "aaa");
    e.clear();

    type_str(&mut *e, "ggtz");
    let cands = e.candidates(10);
    let wb = cands.iter().find(|c| c.text == "五笔").unwrap();
    assert_eq!(wb.comment, "ggtt");
    e.clear();

    type_str(&mut *e, "zgg");
    let cands = e.candidates(10);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "王");
    assert_eq!(cands[0].comment, "ggg");
    e.clear();

    type_str(&mut *e, "ggtz");
    let top_wild = e.candidates(1)[0].text.clone();
    e.key(&Key::press(b'k' as u32, 0));
    assert_eq!(e.take_commit(), top_wild);
    assert!(e.composing());
    assert_eq!(e.input(), "k");
    e.clear();

    let mut e_py = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir
            .path()
            .join("user-py-wild")
            .to_string_lossy()
            .into_owned(),
        pinyin_fallback: Some(Box::new(FakePinyinEngine::new())),
        ..Default::default()
    });
    type_str(&mut *e_py, "ggtz");
    let top_wild_py = e_py.candidates(1)[0].text.clone();
    e_py.key(&Key::press(b'k' as u32, 0));
    assert_eq!(e_py.take_commit(), top_wild_py);
    assert!(e_py.composing());
    assert_eq!(e_py.input(), "k");
}

#[test]
fn pinyin_fallback_mixed_input_and_exact_wubi_priority() {
    let (dir, dict_path) = setup_fixture("pinyin_fallback");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(FakePinyinEngine::new())),
        ..Default::default()
    });

    // 1. Pinyin 5+ letter words
    type_str(&mut *e, "nihao");
    assert!(e.composing());
    assert_eq!(e.preedit().text(), "ni hao");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "你好");
    assert_eq!(cands[0].comment, "wqvb");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "你好");

    type_str(&mut *e, "zhongguo");
    assert_eq!(e.preedit().text(), "zhong guo");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "中国");
    assert_eq!(cands[0].comment, "khlg");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "中国");

    // 2. 4-letter Pinyin with no exact Wubi match
    type_str(&mut *e, "wubi");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "五笔");
    assert_eq!(cands[0].comment, "ggtt");
    e.clear();

    // 3. Exact Wubi top-1 is NEVER displaced by Pinyin fallback
    type_str(&mut *e, "ni");
    let cands = e.candidates(10);
    assert!(cands.len() >= 2);
    assert_eq!(cands[0].text, "快");
    let ni = cands.iter().find(|c| c.text == "你").unwrap();
    assert_eq!(ni.comment, "wq");
    e.clear();

    // 4. Accidental multi-syllable 4-key Wubi codes (`wage`, `tayi`) auto-commit immediately
    //    on the 4th key, while single-syllable Pinyin collisions (`wang`) defer and still
    //    preserve 5th-key 顶屏 commit-and-continue.
    type_str(&mut *e, "wage");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "代表");
    e.key(&Key::press(b'r' as u32, 0));
    assert!(e.composing());
    assert_eq!(e.input(), "r");
    e.clear();

    type_str(&mut *e, "tayi");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "长");
    e.key(&Key::press(b'g' as u32, 0));
    assert!(e.composing());
    assert_eq!(e.input(), "g");
    e.clear();

    type_str(&mut *e, "wang");
    assert!(e.composing());
    assert_eq!(e.candidates(3)[0].text, "佢");
    e.key(&Key::press(b'r' as u32, 0));
    assert_eq!(e.take_commit(), "佢");
    assert!(e.composing());
    assert_eq!(e.input(), "r");
    e.clear();

    // 5. Non-Pinyin unique 4-letter Wubi auto-commits
    type_str(&mut *e, "ltif");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "输入法");

    // 6. z-prefixed Pinyin reverse lookup stays in Pinyin mode across 4th/5th keys
    type_str(&mut *e, "znihao");
    assert_eq!(e.take_commit(), "");
    assert_eq!(e.preedit().text(), "z ni hao");
    assert_eq!(e.unfinished(), "znihao");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "你好");
    assert_eq!(cands[0].comment, "wqvb");
    e.clear();

    type_str(&mut *e, "zbeijing");
    assert_eq!(e.take_commit(), "");
    assert_eq!(e.preedit().text(), "z bei jing");
    assert_eq!(e.unfinished(), "zbeijing");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "北京");
    assert_eq!(cands[0].comment, "uxyi");
    e.clear();

    // 7. Leading-'z' real Pinyin word and 'zhaov' never triggers Wubi 5th-key commit
    type_str(&mut *e, "zuo");
    assert_eq!(e.candidates(5)[0].text, "做");
    e.clear();

    type_str(&mut *e, "zhaov");
    assert_eq!(e.take_commit(), "");
    assert!(e.composing());
    assert_eq!(e.input(), "zhaov");
    e.clear();

    // 8. Short 4-letter Pinyin fallback ('wang') reaches all 30 Pinyin cands with stable paging
    type_str(&mut *e, "wang");
    let all_wang = e.candidates(50);
    assert_eq!(all_wang.len(), 31);
    assert_eq!(all_wang[0].text, "佢");
    assert_eq!(all_wang[1].text, "王");
    let mut paged_wang = Vec::new();
    for _ in 0..10 {
        let pg = e.page();
        for it in &pg.items {
            paged_wang.push(it.text.clone());
        }
        if !pg.has_next {
            break;
        }
        e.change_page(true);
    }
    assert_eq!(paged_wang.len(), all_wang.len());
    for (got, want) in paged_wang.iter().zip(all_wang.iter()) {
        assert_eq!(got, &want.text);
    }
    e.clear();

    // 9. Partial Pinyin fallback selection keeps unconsumed 'hao' in Pinyin mode (not Wubi '虚')
    type_str(&mut *e, "nihao");
    let cands = e.candidates(10);
    let ni_idx = cands.iter().position(|c| c.text == "你").unwrap() as i32;
    e.select_at(ni_idx);
    assert_eq!(e.take_commit(), "你");
    assert!(e.composing());
    assert_eq!(e.input(), "hao");
    assert_eq!(e.candidates(5)[0].text, "好");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "好");
    assert!(!e.composing());
}

#[test]
fn user_learning_my_words_ctrl_delete_and_forget() {
    let (dir, dict_path) = setup_fixture("learning");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "赛博打字\tsai bo da zi\t1000\n一王笔笔\tyi wang bi bi\t2000\nGmail\tgm\t1000\n",
    )
    .unwrap();

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path.clone(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });

    type_str(&mut *e, "pfrp");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "赛博打字");

    e.save();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "一王笔笔\tyi wang bi bi\t2000\nGmail\tgm\t1000\n",
    )
    .unwrap();
    e.reload();
    type_str(&mut *e, "pfrp");
    assert!(e.candidates(5).is_empty());
    e.clear();

    type_str(&mut *e, "gm");
    for c in e.candidates(10) {
        assert_ne!(c.text, "Gmail");
    }
    e.clear();

    type_str(&mut *e, "ggtt");
    let cands = e.candidates(5);
    assert!(cands.len() >= 4);
    assert_eq!(cands[0].text, "一王笔笔");
    assert_eq!(cands[1].text, "五笔");
    assert_eq!(cands[2].text, "来来往往");
    e.clear();

    e.learn("ni", "你好国");
    type_str(&mut *e, "ni");
    assert_eq!(e.candidates(5)[0].text, "快");
    for c in e.candidates(5) {
        assert_ne!(c.text, "你好国");
    }
    e.clear();

    e.learn("zhongguo", "中打国");
    e.learn("zhongguo", "中国好");
    e.save();

    let mut e2 = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });
    type_str(&mut *e2, "krl");
    let cands = e2.candidates(5);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "中打国");
    assert!(cands[0].learned);
    e2.clear();

    e2.learn("wangyibibi", "王一笔笔");
    type_str(&mut *e2, "ggtt");
    let cands = e2.candidates(10);
    assert!(cands.len() >= 5);
    assert_eq!(cands[0].text, "一王笔笔");
    assert_eq!(cands[1].text, "五笔");
    let novel_idx = cands.iter().position(|c| c.text == "王一笔笔").unwrap() as i32;
    e2.highlight_at(novel_idx);
    e2.key(&Key::press(K_DELETE, modifier::CTRL));
    let cands = e2.candidates(10);
    assert!(!cands.iter().any(|c| c.text == "王一笔笔"));
    e2.clear();

    e2.forget();
    assert!(e2.forget_error().is_empty());
    type_str(&mut *e2, "krl");
    assert!(e2.candidates(5).is_empty());
    e2.clear();
    type_str(&mut *e2, "ggtt");
    assert_eq!(e2.candidates(3)[0].text, "一王笔笔");
    e2.clear();

    e2.apply_settings(&Settings::default(), false);
    e2.learn("zhongguo", "中打国");
    type_str(&mut *e2, "krl");
    assert!(e2.candidates(5).is_empty());
}

#[test]
fn concurrent_stores_save_preserves_both_and_ctrl_delete_beats_future_synced() {
    let (dir, dict_path) = setup_fixture("concurrent_stores");
    let user_dir = dir.path().join("concurrent");
    fs::create_dir_all(&user_dir).unwrap();
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&dict_path, 0, 0));

    let fake_now = 1_700_000_000i64;
    let clk: sebtype_wubi::StoreClock = Arc::new(move || fake_now);
    let mut s1 = WubiStore::new();
    let mut s2 = WubiStore::new();
    s1.init(
        user_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    s2.init(
        user_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );

    s1.learn("krlg", "中打国", true, Some(&dict));
    s2.learn("klvb", "中国好", true, Some(&dict));
    s1.save();

    let mut s3 = WubiStore::new();
    s3.init(
        user_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(s3.lookup_exact("krlg").len(), 1);
    assert_eq!(s3.lookup_exact("krlg")[0].text, "中打国");
    assert_eq!(s3.lookup_exact("klvb").len(), 1);
    assert_eq!(s3.lookup_exact("klvb")[0].text, "中国好");

    let sync_dir = user_dir.join("sync").join("peer-laptop");
    fs::create_dir_all(&sync_dir).unwrap();
    fs::write(
        sync_dir.join("wb86_learned.txt"),
        format!(
            "{}wvlg\t你好国\t5\t{}\t0\n",
            WubiStore::HEADER,
            fake_now + 60
        ),
    )
    .unwrap();
    let mut s4 = WubiStore::new();
    s4.init(
        user_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(s4.lookup_exact("wvlg").len(), 1);
    assert_eq!(s4.lookup_exact("wvlg")[0].text, "你好国");
    assert!(s4.remove_learned("wvlg", "你好国"));
    assert!(s4.lookup_exact("wvlg").is_empty());
    s4.save();

    let mut s5 = WubiStore::new();
    s5.init(
        user_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert!(s5.lookup_exact("wvlg").is_empty());

    let user_dir2 = dir.path().join("concurrent-forget");
    fs::create_dir_all(&user_dir2).unwrap();
    let mut f1 = WubiStore::new();
    let mut f2 = WubiStore::new();
    f1.init(
        user_dir2.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    f2.init(
        user_dir2.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    f1.learn("krlg", "中打国", true, Some(&dict));
    f1.learn("krlg", "中打国", true, Some(&dict));
    f2.forget();
    f1.save();

    assert!(f1.lookup_exact("krlg").is_empty());
    let mut f3 = WubiStore::new();
    f3.init(
        user_dir2.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert!(f3.lookup_exact("krlg").is_empty());

    f1.learn("krlg", "中打国", true, Some(&dict));
    assert_eq!(f1.lookup_exact("krlg").len(), 1);
    assert_eq!(f1.lookup_exact("krlg")[0].commits, 1);
}

#[test]
fn paging_does_not_shift_lower_priority_candidate_on_last_page() {
    let dir = TempDir::new("exact_paging");
    let mut b = MiniWubiDictBuilder::default();
    b.add("iiii", "自", 40000);
    b.add("pppp", "定", 40000);
    b.add("wwww", "义", 40000);
    b.add("yyyy", "词", 40000);
    for i in 0..28 {
        b.add("ipwy", &format!("字{i}"), 50000 - (i as u16) * 100);
    }
    let p = write_temp_file(dir.path(), "exact_paging.dict", &b.build());
    let udir = dir.path().join("exact-paging-user");
    fs::create_dir_all(&udir).unwrap();
    let mut e = make_wubi(WubiPaths {
        dict_file: p,
        user_dir: udir.to_string_lossy().into_owned(),
        ..Default::default()
    });
    e.learn("zidingyici", "自定义词");
    let s = Settings {
        page_size: 5,
        ..Settings::default()
    };
    e.apply_settings(&s, true);

    type_str(&mut *e, "ipwy");
    let mut displayed_text = String::new();
    let mut slot_on_page = -1i32;
    for _ in 0..10 {
        let pg = e.page();
        for (i, item) in pg.items.iter().enumerate() {
            if item.text == "自定义词" {
                displayed_text = item.text.clone();
                slot_on_page = i as i32;
                break;
            }
        }
        if slot_on_page >= 0 || !pg.has_next {
            break;
        }
        e.change_page(true);
    }
    assert!(slot_on_page >= 0);
    e.select(slot_on_page);
    assert_eq!(e.take_commit(), displayed_text);
}

#[test]
fn paging_does_not_stop_prematurely_after_deduplication() {
    let dir = TempDir::new("dedup_paging");
    let mut b = MiniWubiDictBuilder::default();
    b.add("a", "工", 60000);
    b.add("a", "戈", 55000);
    b.add("aa", "工", 60000);
    b.add("aaa", "工", 60000);
    b.add("aaaa", "工", 60000);
    b.add("aaab", "戈", 55000);
    for i in 0..40 {
        let mut code = String::from("a");
        code.push((b'a' + (i / 20) as u8) as char);
        code.push((b'b' + (i % 20) as u8) as char);
        b.add(&code, &format!("词{i}"), 50000 - (i as u16) * 100);
    }
    let p = write_temp_file(dir.path(), "paging.dict", &b.build());
    let mut e = make_wubi(WubiPaths {
        dict_file: p,
        ..Default::default()
    });
    type_str(&mut *e, "a");

    let mut total_seen = 0usize;
    for _ in 0..20 {
        let pg = e.page();
        total_seen += pg.items.len();
        if !pg.has_next {
            break;
        }
        e.change_page(true);
    }
    assert_eq!(total_seen, 42);
}

#[test]
fn optional_lm_tie_breaking() {
    let (dir, dict_path) = setup_fixture("lm_tiebreak");
    let lm = Box::new(|ctx: &str, texts: &[String]| -> Vec<f32> {
        texts
            .iter()
            .map(|t| {
                if ctx.contains("是一家") && t == "跨国" {
                    -1.0
                } else {
                    -6.0
                }
            })
            .collect()
    });
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        lm_score: Some(lm),
        ..Default::default()
    });

    type_str(&mut *e, "khlg");
    assert_eq!(e.candidates(3)[0].text, "中国");
    e.clear();

    e.set_context("是一家", "", false);
    type_str(&mut *e, "khlg");
    assert_eq!(e.candidates(3)[0].text, "跨国");
    e.clear();

    type_str(&mut *e, "g");
    assert_eq!(e.candidates(3)[0].text, "一");
}

#[test]
fn caps_lock_syncs_with_mod_lock_and_never_inverts() {
    let (dir, dict_path) = setup_fixture("caps_lock");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });
    assert!(e.available());

    type_str(&mut *e, "kh");
    assert!(!e.key(&Key::press(K_CAPS_LOCK, 0)));
    assert!(e.latin());
    assert_eq!(e.take_commit(), "kh");

    assert!(!e.key(&Key::press(K_CAPS_LOCK, 0)));
    assert!(e.latin());

    assert!(!e.key(&Key::press(K_CAPS_LOCK, modifier::LOCK)));
    assert!(!e.latin());
    assert!(!e.key(&Key::press(K_CAPS_LOCK, modifier::LOCK)));
    assert!(!e.latin());

    type_str(&mut *e, "kh");
    assert!(!e.key(&Key::press(b'A' as u32, modifier::LOCK)));
    assert_eq!(e.take_commit(), "kh");
    assert!(!e.key(&Key::press(b',' as u32, modifier::LOCK)));
    assert!(e.take_commit().is_empty());

    e.set_latin(true);
    assert!(!e.key(&Key::press(K_CAPS_LOCK, 0)));
    assert!(e.latin());
    assert!(!e.key(&Key::press(K_CAPS_LOCK, modifier::LOCK)));
    assert!(e.latin());
    e.set_latin(false);

    assert!(!e.key(&Key::press(K_CAPS_LOCK, modifier::CTRL)));
    assert!(!e.key(&Key::press(K_CAPS_LOCK, modifier::ALT)));
    assert!(!e.latin());
}

#[test]
fn context_privacy_hygiene_punctuation_recent_context_and_session_cache() {
    let dir = TempDir::new("ctx_hygiene");
    let mut b = MiniWubiDictBuilder::default();
    b.add("g", "一", 60000);
    b.add("g", "王", 50000);
    b.add("qwer", "甲词", 50000);
    b.add("qwer", "乙词", 40000);
    let p = write_temp_file(dir.path(), "ctx_hygiene.dict", &b.build());

    let last_lm_ctx = Arc::new(Mutex::new(String::new()));
    let lm_calls = Arc::new(Mutex::new(0usize));
    let favor_second = Arc::new(Mutex::new(false));
    let ctx_clone = Arc::clone(&last_lm_ctx);
    let calls_clone = Arc::clone(&lm_calls);
    let favor_clone = Arc::clone(&favor_second);

    let mut e = make_wubi(WubiPaths {
        dict_file: p.clone(),
        user_dir: dir.path().join("user-ctx").to_string_lossy().into_owned(),
        lm_score: Some(Box::new(move |ctx, cands| {
            *ctx_clone.lock().unwrap() = ctx.to_owned();
            *calls_clone.lock().unwrap() += 1;
            let mut scores = vec![-2.0f32; cands.len()];
            if *favor_clone.lock().unwrap() && cands.len() >= 2 {
                scores[0] = -2.5;
                scores[1] = -1.3;
            }
            scores
        })),
        ..Default::default()
    });
    assert!(e.available());

    type_str(&mut *e, "qwer");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "甲词");
    assert!(e.key(&Key::press(b',' as u32, 0)));
    assert_eq!(e.take_commit(), "，");
    type_str(&mut *e, "ab");
    assert!(!e.key(&Key::press(b'A' as u32, modifier::LOCK)));
    assert_eq!(e.take_commit(), "ab");
    *lm_calls.lock().unwrap() = 0;
    type_str(&mut *e, "qwer");
    let _ = e.candidates(4);
    assert!(*lm_calls.lock().unwrap() > 0);
    assert_eq!(*last_lm_ctx.lock().unwrap(), "甲词，ab");

    e.clear();
    e.set_context("北京上海", "", false);
    assert!(!e.key(&Key::press(K_BACKSPACE, modifier::ALT)));
    *lm_calls.lock().unwrap() = 0;
    last_lm_ctx.lock().unwrap().clear();
    type_str(&mut *e, "qwer");
    let _ = e.candidates(4);
    assert_eq!(*lm_calls.lock().unwrap(), 0);

    e.clear();
    e.set_context("北京", "", false);
    e.clear();
    *lm_calls.lock().unwrap() = 0;
    last_lm_ctx.lock().unwrap().clear();
    type_str(&mut *e, "qwer");
    let _ = e.candidates(4);
    assert_eq!(*lm_calls.lock().unwrap(), 0);

    e.set_context("北京", "", false);
    e.set_field(Field::Password);
    e.set_context("secret", "", false);
    e.set_field(Field::Text);
    *lm_calls.lock().unwrap() = 0;
    type_str(&mut *e, "qwer");
    let _ = e.candidates(4);
    assert_eq!(*lm_calls.lock().unwrap(), 0);

    e.clear();
    assert!(!e.key(&Key::press(b'1' as u32, 0)));
    e.set_context("1", "", false);
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(e.take_commit(), ".");
    assert!(!e.key(&Key::press(b'1' as u32, 0)));
    e.set_context("1$", "", false);
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(e.take_commit(), "。");
    assert!(!e.key(&Key::press(b'1' as u32, 0)));
    e.set_context("1.", "", false);
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(e.take_commit(), "。");

    e.clear();
    e.set_context("北京", "", false);
    e.forget();
    *lm_calls.lock().unwrap() = 0;
    type_str(&mut *e, "qwer");
    let _ = e.candidates(4);
    assert_eq!(*lm_calls.lock().unwrap(), 0);

    e.clear();
    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(6000))));
    rc.record_turn("app.wubi", "热爱祖国");
    rc.record_commit("app.wubi", "乙词", "qwer", Lang::Chinese);
    rc.record_commit("app.wubi", "王", "g", Lang::Chinese);
    e.set_recent_context(Some(Arc::clone(&rc)), "app.wubi");

    *lm_calls.lock().unwrap() = 0;
    last_lm_ctx.lock().unwrap().clear();
    *favor_second.lock().unwrap() = false;
    type_str(&mut *e, "qwer");
    let c_flat = e.candidates(4);
    assert!(c_flat.len() >= 2);
    assert!(*lm_calls.lock().unwrap() > 0);
    assert!(last_lm_ctx.lock().unwrap().contains("热爱祖国"));
    assert_eq!(c_flat[0].text, "甲词");
    e.clear();

    *favor_second.lock().unwrap() = true;
    type_str(&mut *e, "qwer");
    let c_tie = e.candidates(4);
    assert!(c_tie.len() >= 2);
    assert_eq!(c_tie[0].text, "乙词");
    e.clear();

    let mut no_lm = make_wubi(WubiPaths {
        dict_file: p,
        user_dir: dir.path().join("user-nolm").to_string_lossy().into_owned(),
        ..Default::default()
    });
    no_lm.set_recent_context(Some(Arc::clone(&rc)), "app.wubi");
    type_str(&mut *no_lm, "qwer");
    assert_eq!(no_lm.candidates(4)[0].text, "甲词");

    type_str(&mut *e, "g");
    assert_eq!(e.candidates(4)[0].text, "一");
}

#[test]
fn pinyin_fallback_context_forwarding_and_fixed_short_codes() {
    let dir = TempDir::new("ctx_py_3char");
    let mut b = MiniWubiDictBuilder::default();
    b.add("g", "一", 60000);
    b.add("g", "王", 50000);
    b.add("gg", "五", 55000);
    b.add("gg", "王", 45000);
    b.add("qwe", "甲三", 50000);
    b.add("qwe", "乙三", 40000);
    b.add("qwer", "甲四", 50000);
    b.add("qwer", "乙四", 40000);
    let p = write_temp_file(dir.path(), "ctx_py_3char.dict", &b.build());

    let second_boost = Arc::new(Mutex::new(0.0f32));
    let boost_clone = Arc::clone(&second_boost);
    let mut e = make_wubi(WubiPaths {
        dict_file: p,
        user_dir: dir.path().join("user-py3").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(FakePinyinEngine::new())),
        lm_score: Some(Box::new(move |_ctx, cands| {
            let mut scores = vec![-4.0f32; cands.len()];
            if cands.len() >= 2 {
                scores[1] = -4.0 + *boost_clone.lock().unwrap();
            }
            scores
        })),
        ..Default::default()
    });
    assert!(e.available());

    type_str(&mut *e, "zgushi");
    assert_eq!(e.candidates(4)[0].text, "股市");
    e.clear();

    e.set_context("讲", "", false);
    type_str(&mut *e, "zgushi");
    assert_eq!(e.candidates(4)[0].text, "故事");
    e.select_at(0);
    assert_eq!(e.take_commit(), "故事");

    e.set_context("", "", false);
    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(7000))));
    rc.record_turn("app.wubi", "讲");
    e.set_recent_context(Some(Arc::clone(&rc)), "app.wubi");
    type_str(&mut *e, "zgushi");
    assert_eq!(e.candidates(4)[0].text, "故事");
    e.clear();

    e.set_field(Field::Password);
    e.set_field(Field::Text);
    e.set_recent_context(Some(Arc::clone(&rc)), "");
    type_str(&mut *e, "zgushi");
    assert_eq!(e.candidates(4)[0].text, "股市");
    e.clear();

    *second_boost.lock().unwrap() = 4.0;
    for (code, first) in [("g", "一"), ("gg", "五"), ("qwe", "甲三")] {
        e.set_context("关于", "", false);
        type_str(&mut *e, code);
        assert_eq!(e.candidates(4)[0].text, first, "fixed short code={code}");
        e.clear();
    }

    e.set_context("关于", "", false);
    type_str(&mut *e, "qwer");
    assert_eq!(e.candidates(4)[0].text, "乙四");
    e.clear();
}

#[test]
fn real_wb86_dict_mmap_lookups_conv_and_core_integration() {
    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(
        real_dict.is_file(),
        "expected real wb86.dict at {}",
        real_dict.display()
    );

    let mut dict = WubiDict::new();
    assert!(dict.open_file(&real_dict, 0, 0));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert!(
        dict.entry_count() > 50_000,
        "entry_count={}",
        dict.entry_count()
    );
    assert!(dict.rev_count() > 20_000, "rev_count={}", dict.rev_count());

    // Canonical Wubi 86 一级简码 & multi-char phrases
    assert_eq!(dict.lookup_exact("g", 8)[0].text, "一");
    assert_eq!(dict.lookup_exact("f", 8)[0].text, "地");
    assert_eq!(dict.lookup_exact("d", 8)[0].text, "在");
    assert_eq!(dict.lookup_exact("k", 8)[0].text, "中");
    assert_eq!(dict.lookup_exact("w", 8)[0].text, "人");
    assert_eq!(dict.lookup_exact("q", 8)[0].text, "我");
    assert_eq!(dict.lookup_exact("ggtt", 8)[0].text, "五笔");
    assert_eq!(dict.lookup_exact("khlg", 8)[0].text, "中国");
    assert_eq!(dict.lookup_exact("wqvb", 8)[0].text, "你好");

    // Prefix, wildcard, reverse, phrase encoding, and OpenCC s2t/t2s on real wb86.dict
    let pref = dict.lookup_prefix("khl", 16);
    assert!(pref.iter().any(|m| m.text == "中国"));

    let wild = dict.lookup_wildcard("ggtz", 32);
    assert!(wild.iter().any(|m| m.text == "五笔"));

    let rev_zhong = dict.lookup_reverse("中").unwrap();
    assert_eq!(rev_zhong.short_code, "k");
    assert_eq!(dict.encode_phrase("中国"), "khlg");
    assert_eq!(dict.to_traditional("中国五笔输入法"), "中國五筆輸入法");
    assert_eq!(dict.to_simplified("中國五筆輸入法"), "中国五笔输入法");

    // Unaligned sub-file mmap against real wb86.dict
    let dir = TempDir::new("real_wb86_subfile");
    let raw = fs::read(&real_dict).unwrap();
    let mut padded = vec![0x5a; 5];
    padded.extend_from_slice(&raw);
    let container = write_temp_file(dir.path(), "real_container.bin", &padded);
    let mut sub = WubiDict::new();
    assert!(sub.open_file(&container, 5, raw.len() as i64));
    assert!(sub.verify_checksum());
    assert_eq!(sub.entry_count(), dict.entry_count());
    assert_eq!(sub.lookup_exact("ggtt", 4)[0].text, "五笔");

    // End-to-end Core + WubiEngine over real wb86.dict
    let dict_str = real_dict.to_string_lossy().into_owned();
    let user_str = dir.path().join("core-user").to_string_lossy().into_owned();
    let mut core = Core::with_default_clock(
        Box::new(move |lang| {
            if lang == Lang::Chinese {
                Some(make_wubi(WubiPaths {
                    dict_file: dict_str.clone(),
                    user_dir: user_str.clone(),
                    ..Default::default()
                }))
            } else {
                None
            }
        }),
        Settings::default(),
    );
    core.select_language(Lang::Chinese);
    for b in "ggtt ".bytes() {
        core.key(&Key::press(b as u32, 0));
        core.key(&Key::release(b as u32, 0));
    }
    assert_eq!(core.take_commit(), "五笔");
}

#[test]
fn opencc_mixed_ascii_cjk_longer_than_max_phrase_bytes_does_not_panic() {
    // Regression test: `pos + max_phrase_bytes` landing mid-UTF-8 char must never panic.
    let (_dir, dict_path) = setup_fixture("opencc_utf8_boundary");
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&dict_path, 0, 0));

    let mixed_s2t = format!("a{}", "中国".repeat(16));
    let expected_s2t = format!("a{}", "中國".repeat(16));
    assert_eq!(dict.to_traditional(&mixed_s2t), expected_s2t);
    assert_eq!(dict.to_simplified(&expected_s2t), mixed_s2t);

    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    let mut real = WubiDict::new();
    assert!(real.open_file(&real_dict, 0, 0));

    let long_simp = format!("a{}", "中".repeat(20));
    assert_eq!(real.to_traditional(&long_simp), long_simp);
    assert_eq!(real.to_simplified(&long_simp), long_simp);

    let long_sentence_simp = "a今天我们一起去公园散步然后回家吃饭睡觉输入法中国";
    let long_sentence_trad = real.to_traditional(long_sentence_simp);
    assert!(long_sentence_trad.starts_with("a今天我們"));
    assert!(long_sentence_trad.ends_with("輸入法中國"));
    assert_eq!(real.to_simplified(&long_sentence_trad), long_sentence_simp);

    // WubiEngine::set_context calls to_simplified() on arbitrary user text.
    let mut engine = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        ..Default::default()
    });
    engine.set_context(long_sentence_simp, "", false);
    engine.set_context(&long_sentence_trad, "", false);
}

#[test]
fn store_tolerates_truncated_wal_invalid_utf8_strict_parsing_and_symlink_sync_dir() {
    let (dir, dict_path) = setup_fixture("store_corruption");
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&dict_path, 0, 0));
    let fake_now = 1_700_000_000i64;
    let clk: sebtype_wubi::StoreClock = Arc::new(move || fake_now);

    // 1. WAL truncated mid-UTF-8 character (and without trailing newline) preserves valid prior lines.
    let wal_dir = dir.path().join("wal-trunc");
    fs::create_dir_all(&wal_dir).unwrap();
    let mut wal_bytes = Vec::new();
    wal_bytes.extend_from_slice(format!("krlg\t中打国\t2\t{fake_now}\t0\n").as_bytes());
    // Second line has invalid UTF-8 bytes mid-line (simulating a torn write / disk corruption) with newline,
    // followed by another valid line, followed by a truncated mid-char trailing line without newline.
    wal_bytes.extend_from_slice(b"klvb\t\xe4\xb8\t1\t1700000000\t0\n");
    wal_bytes.extend_from_slice(format!("wvlg\t你好国\t3\t{fake_now}\t0\n").as_bytes());
    wal_bytes.extend_from_slice(b"ggtt\t\xe4\xb8"); // truncated mid-3-byte UTF-8 char, no '\n'
    fs::write(wal_dir.join("wb86_learned.wal"), &wal_bytes).unwrap();

    let mut store = WubiStore::new();
    store.init(
        wal_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(store.lookup_exact("krlg").len(), 1);
    assert_eq!(store.lookup_exact("krlg")[0].text, "中打国");
    assert_eq!(store.lookup_exact("wvlg").len(), 1);
    assert_eq!(store.lookup_exact("wvlg")[0].text, "你好国");
    assert!(store.lookup_exact("klvb").is_empty());

    // After reload compacted the WAL, re-opening must still keep both valid learned entries!
    let mut store2 = WubiStore::new();
    store2.init(
        wal_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(store2.lookup_exact("krlg").len(), 1);
    assert_eq!(store2.lookup_exact("wvlg").len(), 1);

    // 2. Corrupted invalid-UTF-8 row inside wb86_learned.tsv, extra columns, and leading '+' ints.
    let tsv_dir = dir.path().join("tsv-corrupt");
    fs::create_dir_all(&tsv_dir).unwrap();
    let mut tsv_bytes = Vec::new();
    tsv_bytes.extend_from_slice(WubiStore::HEADER.as_bytes());
    tsv_bytes.extend_from_slice(format!("krlg\t中打国\t4\t{fake_now}\t0\n").as_bytes());
    tsv_bytes.extend_from_slice(b"bad\t\xff\xfe\t1\t1700000000\t0\n"); // invalid UTF-8 row
    tsv_bytes.extend_from_slice(format!("klvb\t中国好\t1\t{fake_now}\t0\textra\n").as_bytes()); // extra col
    tsv_bytes.extend_from_slice(format!("wvlg\t你好国\t+1\t{fake_now}\t0\n").as_bytes()); // leading '+'
    fs::write(tsv_dir.join("wb86_learned.tsv"), &tsv_bytes).unwrap();

    let mut tsv_store = WubiStore::new();
    tsv_store.init(
        tsv_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(tsv_store.lookup_exact("krlg").len(), 1);
    assert_eq!(tsv_store.lookup_exact("krlg")[0].text, "中打国");
    assert!(tsv_store.lookup_exact("klvb").is_empty());
    assert!(tsv_store.lookup_exact("wvlg").is_empty());
    tsv_store.save();
    let mut tsv_reloaded = WubiStore::new();
    tsv_reloaded.init(
        tsv_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(tsv_reloaded.lookup_exact("krlg").len(), 1);

    // 3. Symlinked device directory under sync/ is followed and loaded on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_target = dir.path().join("external-peer");
        fs::create_dir_all(&sym_target).unwrap();
        fs::write(
            sym_target.join("wb86_learned.txt"),
            format!("{}klvb\t中国好\t5\t{fake_now}\t0\n", WubiStore::HEADER),
        )
        .unwrap();
        let sync_dir = tsv_dir.join("sync");
        fs::create_dir_all(&sync_dir).unwrap();
        symlink(&sym_target, sync_dir.join("linked-peer")).unwrap();

        let mut sym_store = WubiStore::new();
        sym_store.init(
            tsv_dir.to_string_lossy().into_owned(),
            Some(&dict),
            Some(Arc::clone(&clk)),
        );
        assert_eq!(sym_store.lookup_exact("klvb").len(), 1);
        assert_eq!(sym_store.lookup_exact("klvb")[0].text, "中国好");
    }
}

#[test]
fn store_preserves_forgotten_on_read_error_and_guards_i64_max_timestamps() {
    let (dir, dict_path) = setup_fixture("store_polish");
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&dict_path, 0, 0));
    let fake_now = 1_700_000_000i64;
    let clk: sebtype_wubi::StoreClock = Arc::new(move || fake_now);

    // 1. Corrupt i64::MAX timestamps in TSV never panic on learn()/forget() and never disable learning.
    let max_dir = dir.path().join("i64-max");
    fs::create_dir_all(&max_dir).unwrap();
    fs::write(
        max_dir.join("wb86_learned.tsv"),
        format!(
            "{}krlg\t中打国\t1\t{}\t0\nklvb\t中国好\t2\t{fake_now}\t0\n",
            WubiStore::HEADER,
            i64::MAX
        ),
    )
    .unwrap();
    let mut s = WubiStore::new();
    s.init(
        max_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    // Out-of-skew i64::MAX entry is ignored; valid entry loads; re-learning krlg works cleanly without overflow.
    assert!(s.lookup_exact("krlg").is_empty());
    assert_eq!(s.lookup_exact("klvb").len(), 1);
    s.learn("krlg", "中打国", true, Some(&dict));
    assert_eq!(s.lookup_exact("krlg").len(), 1);
    s.learn("krlg", "新词", true, Some(&dict));
    assert_eq!(s.lookup_exact("krlg").len(), 2);
    // forget() also ignores corrupt i64::MAX timestamps so subsequent learning still works.
    s.forget();
    assert!(s.forget_error().is_empty());
    s.learn("krlg", "中打国", true, Some(&dict));
    assert_eq!(s.lookup_exact("krlg").len(), 1);

    // 2. Transient read error on wb86_learned.forgotten preserves in-memory watermarks across reload()
    //    and causes forget() to report an error without clobbering.
    let forg_dir = dir.path().join("forg-err");
    let peer_dir = forg_dir.join("sync").join("peer");
    fs::create_dir_all(&peer_dir).unwrap();
    fs::write(
        peer_dir.join("wb86_learned.txt"),
        format!("{}wvlg\t你好国\t3\t{fake_now}\t0\n", WubiStore::HEADER),
    )
    .unwrap();

    let mut fs_store = WubiStore::new();
    fs_store.init(
        forg_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::clone(&clk)),
    );
    assert_eq!(fs_store.lookup_exact("wvlg").len(), 1);
    fs_store.forget();
    assert!(fs_store.lookup_exact("wvlg").is_empty());

    // Simulate a non-NotFound read error on wb86_learned.forgotten by replacing it with a directory.
    let forg_path = forg_dir.join("wb86_learned.forgotten");
    fs::remove_file(&forg_path).unwrap();
    fs::create_dir(&forg_path).unwrap();

    fs_store.reload(Some(&dict));
    assert!(
        fs_store.lookup_exact("wvlg").is_empty(),
        "forgotten synced entry must not reappear on .forgotten read error"
    );
    fs_store.forget();
    assert!(!fs_store.forget_error().is_empty());
}

#[test]
fn wubi_forget_and_save_do_not_touch_pinyin_fallback_and_recency_accepts_wubi() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SpyPinyin {
        forgets: Arc<AtomicUsize>,
        saves: Arc<AtomicUsize>,
    }

    impl Engine for SpyPinyin {
        fn key(&mut self, _: &Key) -> bool {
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
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn forget(&mut self) {
            self.forgets.fetch_add(1, Ordering::SeqCst);
        }
        fn save(&mut self) {
            self.saves.fetch_add(1, Ordering::SeqCst);
        }
    }

    let (dir, dict_path) = setup_fixture("forget_isolation");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    let forgets = Arc::new(AtomicUsize::new(0));
    let saves = Arc::new(AtomicUsize::new(0));

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(SpyPinyin {
            forgets: Arc::clone(&forgets),
            saves: Arc::clone(&saves),
        })),
        lm_score: Some(Box::new(|_ctx, texts| {
            texts
                .iter()
                .map(|t| if t == "来来往往" { -0.7 } else { -2.0 })
                .collect()
        })),
        ..Default::default()
    });

    e.learn("krlg", "中打国");
    e.save();
    assert_eq!(
        saves.load(Ordering::SeqCst),
        0,
        "WubiEngine::save() must not overwrite Pinyin fallback store"
    );
    e.forget();
    assert_eq!(
        forgets.load(Ordering::SeqCst),
        0,
        "WubiEngine::forget() must not wipe Pinyin fallback learned words"
    );

    // Without session boost, -2.0 beats -0.7 - 2.5*ln(2) (-2.43), so "五笔" stays first.
    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(7000))));
    rc.record_turn("app.wubi", "今天");
    e.set_recent_context(Some(Arc::clone(&rc)), "app.wubi");
    type_str(&mut *e, "ggtt");
    assert_eq!(e.candidates(4)[0].text, "五笔");
    e.clear();

    // RecentContext commit tagged Lang::Wubi adds SESSION_BOOST (+0.8), lifting "来来往往" to #1.
    rc.record_commit("app.wubi", "来来往往", "", Lang::Wubi);
    type_str(&mut *e, "ggtt");
    assert_eq!(e.candidates(4)[0].text, "来来往往");
    e.clear();
}

#[test]
fn wubi_types_are_send() {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}
    assert_send::<sebtype_wubi::WubiEngine>();
    assert_send::<WubiDict>();
    assert_sync::<WubiDict>();
    assert_send::<WubiStore>();
}

#[test]
fn defer_for_exact_pinyin_only_defers_single_canonical_syllable_on_real_dict() {
    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&real_dict, 0, 0));
    let dir = TempDir::new("defer_real_dict");
    let mut e = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(FakePinyinEngine::new())),
        ..Default::default()
    });

    // Accidental multi-syllable or `v`-as-`ü` unique 4-key codes auto-commit on 4th key.
    for (code, expected) in [
        ("tayi", "长"),
        ("yocu", "变"),
        ("pena", "农民"),
        ("pudu", "实"),
        ("maga", "典型"),
        ("dide", "有没有"),
        ("waye", "袋"),
        ("fajv", "堰"),
        ("gexv", "青绿"),
    ] {
        assert_eq!(dict.exact_count(code), 1, "expected unique code={code}");
        type_str(&mut *e, code);
        assert!(
            !e.composing(),
            "expected unique 4-key code `{code}` to auto-commit `{expected}`"
        );
        assert_eq!(e.take_commit(), expected, "code={code}");
    }

    // Unique single canonical 4-letter Pinyin syllables defer auto-commit when Pinyin fallback is on.
    for (code, wubi_top) in [
        ("geng", "表情"),
        ("sang", "柜"),
        ("tuan", "街头巷尾"),
        ("beng", "阴司"),
        ("nuan", "习艺"),
        ("seng", "棚屋"),
        ("wang", "佢"),
    ] {
        assert_eq!(dict.exact_count(code), 1, "expected unique code={code}");
        type_str(&mut *e, code);
        assert!(
            e.composing(),
            "expected single-syllable `{code}` to defer auto-commit for Pinyin 混输"
        );
        assert_eq!(e.candidates(4)[0].text, wubi_top, "code={code}");
        e.clear();
    }
}

#[test]
fn apostrophe_exact_wubi4_zfi_guard_and_empty_non_pinyin_fifth_key() {
    struct RecordingPinyin {
        raw: String,
        queries: Arc<Mutex<Vec<String>>>,
        inner: FakePinyinEngine,
    }

    impl Engine for RecordingPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (k.sym == b'\'' as u32 || (b'a' as u32..=b'z' as u32).contains(&k.sym))
            {
                self.raw.push(k.sym as u8 as char);
                let _ = self.inner.key(k);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            let mut p = Preedit::default();
            if !self.raw.is_empty() {
                p.segments.push(Segment::new(self.raw.clone(), true, true));
            }
            p
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
            self.inner.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, max: i32) -> Vec<Candidate> {
            self.queries.lock().unwrap().push(self.raw.clone());
            if self.raw == "xi'an" {
                return vec![Candidate::new("西安")];
            }
            self.inner.candidates(max)
        }
    }

    let dir = TempDir::new("apos_and_fifth_key");
    let mut b = make_standard_wubi_fixture();
    // Add a second candidate on `wage` so `wage` stays composing on 4th key for apostrophe test.
    b.add("wage", "代工", 30000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    let queries = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(RecordingPinyin {
            raw: String::new(),
            queries: Arc::clone(&queries),
            inner: FakePinyinEngine::new(),
        })),
        ..Default::default()
    });

    // 1. Exact 4-key Wubi code (`wage`, colliding so composing) + `'` commits instead of appending `'`.
    type_str(&mut *e, "wage");
    assert!(e.composing());
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "代表‘");

    // Single-syllable deferred 4-key exact Wubi code (`wang`) + `'` also commits cleanly.
    e.clear();
    type_str(&mut *e, "wang");
    assert!(e.composing());
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "佢‘");

    // 2. Incomplete z-prefixed syllable `zfi` + `'` must NOT append `'` or query literal `"zfi'"`.
    queries.lock().unwrap().clear();
    e.clear();
    type_str(&mut *e, "zfi");
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert!(!e.composing());
    let _ = e.take_commit();
    assert!(
        !queries.lock().unwrap().iter().any(|q| q.contains("zfi'")),
        "literal `zfi'` must never hit Pinyin fallback: {:?}",
        *queries.lock().unwrap()
    );

    // Valid z-prefixed syllable separator `zxi'an` still works cleanly.
    e.clear();
    type_str(&mut *e, "zxi'an");
    assert!(e.composing());
    assert_eq!(e.candidates(4)[0].text, "西安");
    e.clear();

    // 3. Mistyped empty non-Pinyin 4-key code (`abcd`) or empty wildcard (`zzzz`) + 5th letter
    //    clears composition and starts cleanly with the 5th letter even with Pinyin fallback.
    type_str(&mut *e, "abcd");
    assert!(e.composing());
    e.key(&Key::press(b'g' as u32, 0));
    assert!(e.composing());
    assert_eq!(e.input(), "g");
    assert_eq!(e.candidates(2)[0].text, "一");
    e.clear();

    type_str(&mut *e, "zzzz");
    assert!(e.composing());
    e.key(&Key::press(b'g' as u32, 0));
    assert!(e.composing());
    assert_eq!(e.input(), "g");
    assert_eq!(e.candidates(2)[0].text, "一");
    e.clear();
}

#[test]
fn pinyin_fallback_unencodable_han_never_leaks_pinyin_code() {
    struct RareCharPinyin {
        raw: String,
    }

    impl Engine for RareCharPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            Preedit::default()
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            if self.raw == "wubi" {
                // "龘" is a valid CJK Han char absent from the mini fixture dict, so encode_phrase == "".
                vec![Candidate::new("龘")]
            } else {
                Vec::new()
            }
        }
    }

    let (dir, dict_path) = setup_fixture("no_pinyin_leak");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path.clone(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(RareCharPinyin { raw: String::new() })),
        ..Default::default()
    });

    type_str(&mut *e, "wubi");
    let cands = e.candidates(5);
    assert_eq!(cands[0].text, "龘");
    assert_eq!(cands[0].comment, "");
    e.select_at(0);
    assert_eq!(e.take_commit(), "龘");
    e.save();

    // Reopen without Pinyin fallback: "wubi" must NOT have learned "龘"!
    let mut e_pure = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });
    type_str(&mut *e_pure, "wubi");
    assert!(
        e_pure.candidates(5).is_empty(),
        "Pinyin spelling `wubi` must never leak into Wubi learned store"
    );
}

#[test]
fn learned_novel_word_ranking_lm_12_pagination_cache_session_boost_and_py_context() {
    let dir = TempDir::new("learned_lm_session");
    let mut b = MiniWubiDictBuilder::default();
    // Single chars to encode novel phrases.
    b.add("tmgt", "微", 40000);
    b.add("wygg", "信", 40000);
    b.add("khkk", "中", 50000);
    b.add("lgyi", "国", 50000);
    b.add("ftxb", "老", 40000);
    b.add("aaaa", "甲", 40000);
    b.add("bbbb", "乙", 40000);
    b.add("cccc", "丙", 40000);
    b.add("dddd", "丁", 40000);

    // 1. Rare static collision on `tmwy` (like real wb86.dict `tmwy -> 笍`, freq 14918).
    b.add("tmwy", "笍", 14918);

    // 2. Common static collisions on `kflg` (high freq) so a learned novel word (`中老国` -> `kflg`)
    //    sits at index > 0 without LM, reports `learned == true`, and can be promoted by LM.
    b.add("kflg", "高词一", 52000);
    b.add("kflg", "高词二", 45000);

    // 3. 4-key code with 30 static collisions to test LM_MAX_SCORED = 12, pagination LM cache,
    //    and decoupled SESSION_BOOST without LM.
    for i in 0..30 {
        b.add("abcd", &format!("重码{i:02}"), 50000 - (i as u16) * 500);
    }

    // 4. 3-key 简码 collisions to verify 1-3 key fixed order is untouched by SESSION_BOOST.
    b.add("abc", "简一", 50000);
    b.add("abc", "简二", 45000);
    b.add("abc", "简三", 40000);
    b.add("abc", "简四", 35000);

    let dict_path = write_temp_file(dir.path(), "rank.dict", &b.build());
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let lm_calls = Arc::new(Mutex::new(0usize));
    let lm_calls_c = Arc::clone(&lm_calls);
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path.clone(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        lm_score: Some(Box::new(move |ctx, texts| {
            *lm_calls_c.lock().unwrap() += 1;
            texts
                .iter()
                .map(|t| {
                    if ctx.contains("发个") && t == "中老国" {
                        0.0
                    } else if ctx.contains("选第十一") && t == "重码10" {
                        5.0
                    } else {
                        -6.0
                    }
                })
                .collect()
        })),
        ..Default::default()
    });

    // (a) Learned novel word `微信` (`tmwy`) beats rare static collision `笍` immediately.
    e.learn("", "微信");
    type_str(&mut *e, "tmwy");
    let tmwy = e.candidates(5);
    assert_eq!(tmwy[0].text, "微信");
    assert!(tmwy[0].learned);
    assert_eq!(tmwy[1].text, "笍");
    assert!(!tmwy[1].learned);
    e.clear();

    // (b) Learned novel word `中老国` (`kflg`) sits below high-freq static entries without LM,
    //     accurately reports `learned == true` at index > 0, and participates in LM tie-breaking.
    e.learn("", "中老国");
    type_str(&mut *e, "kflg");
    let kflg_no_ctx = e.candidates(5);
    assert_eq!(kflg_no_ctx[0].text, "高词一");
    assert_eq!(kflg_no_ctx[1].text, "高词二");
    assert_eq!(kflg_no_ctx[2].text, "中老国");
    assert!(
        kflg_no_ctx[2].learned,
        "learned flag must not be masked out at index > 0"
    );
    e.clear();

    // With LM context favoring `中老国`, the novel learned word participates in LM tie-breaking!
    e.set_context("发个", "", false);
    type_str(&mut *e, "kflg");
    let kflg_ctx = e.candidates(5);
    assert_eq!(kflg_ctx[0].text, "中老国");
    assert!(kflg_ctx[0].learned);
    e.clear();

    // (c) LM_MAX_SCORED = 12 reaches index 10 (`重码10`) and pagination deduplicates LM calls.
    *lm_calls.lock().unwrap() = 0;
    e.set_context("选第十一", "", false);
    type_str(&mut *e, "abcd");
    let page1 = e.candidates(24);
    assert_eq!(page1[0].text, "重码10");
    assert_eq!(*lm_calls.lock().unwrap(), 1);
    let page2 = e.candidates(48);
    assert_eq!(page2.len(), 30);
    assert_eq!(page2[0].text, "重码10");
    assert_eq!(
        *lm_calls.lock().unwrap(),
        1,
        "pagination candidates(24)->candidates(48) must reuse cached LM scores"
    );
    e.clear();

    // (d) Decoupled SESSION_BOOST works without LM (`lm_score: None`) for 4-key collisions
    //     while keeping rank-0 and 1-3 key 简码 fixed order intact.
    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(8000))));
    rc.record_commit("app.wubi", "重码03", "abcd", Lang::Wubi);
    rc.record_commit("app.wubi", "简四", "abc", Lang::Wubi);
    let mut no_lm = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user-nolm").to_string_lossy().into_owned(),
        ..Default::default()
    });
    no_lm.set_recent_context(Some(Arc::clone(&rc)), "app.wubi");

    type_str(&mut *no_lm, "abcd");
    let boosted = no_lm.candidates(6);
    assert_eq!(boosted[0].text, "重码00");
    assert_eq!(boosted[1].text, "重码01");
    assert_eq!(
        boosted[2].text, "重码03",
        "SESSION_BOOST must lift recently committed 4-key candidate even without LM"
    );
    assert_eq!(boosted[3].text, "重码02");
    no_lm.clear();

    // 3-key 简码 order must remain strictly fixed.
    type_str(&mut *no_lm, "abc");
    let short = no_lm.candidates(4);
    assert_eq!(short[0].text, "简一");
    assert_eq!(short[1].text, "简二");
    assert_eq!(short[2].text, "简三");
    assert_eq!(short[3].text, "简四");
    no_lm.clear();

    // (e) `sync_pinyin_fallback_context` composes cross-turn recent context even when live
    //     `context_before` is 1-3 chars.
    struct CtxSpyPinyin {
        last_ctx: Arc<Mutex<String>>,
    }
    impl Engine for CtxSpyPinyin {
        fn key(&mut self, _: &Key) -> bool {
            true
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
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn set_context(&mut self, before: &str, _after: &str, _selection: bool) {
            *self.last_ctx.lock().unwrap() = before.to_owned();
        }
        fn candidates(&mut self, _: i32) -> Vec<Candidate> {
            vec![Candidate::new("故事")]
        }
    }

    let spy_ctx = Arc::new(Mutex::new(String::new()));
    let (_d2, std_dict) = setup_fixture("py_ctx_compose");
    let mut e_ctx = make_wubi(WubiPaths {
        dict_file: std_dict,
        pinyin_fallback: Some(Box::new(CtxSpyPinyin {
            last_ctx: Arc::clone(&spy_ctx),
        })),
        ..Default::default()
    });
    let rc2 = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(9000))));
    rc2.record_turn("app.wubi", "我想讲");
    e_ctx.set_recent_context(Some(Arc::clone(&rc2)), "app.wubi");
    e_ctx.set_context("一个", "", false);
    type_str(&mut *e_ctx, "zgushi");
    let _ = e_ctx.candidates(4);
    let forwarded = spy_ctx.lock().unwrap().clone();
    assert!(
        forwarded.contains("我想讲") && forwarded.ends_with("一个"),
        "expected composed cross-turn + live context, got {forwarded:?}"
    );
}

#[test]
fn dict_lookup_prefix_partial_select_and_wildcard_single_char_tiebreak() {
    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&real_dict, 0, 0));

    // Partial selection in `lookup_prefix` must match full results prefix-by-prefix.
    let full = dict.lookup_prefix("g", 512);
    assert!(full.len() >= 200);
    for k in [1, 5, 24, 64, 200] {
        let partial = dict.lookup_prefix("g", k);
        assert_eq!(partial.len(), k);
        assert_eq!(
            partial,
            &full[..k],
            "mismatch for lookup_prefix(\"g\", {k})"
        );
    }

    // Wildcard lookup breaks `freq` ties in favor of `FLAG_SINGLE_CHAR`.
    let dir = TempDir::new("wild_tiebreak");
    let mut b = MiniWubiDictBuilder::default();
    b.add("ggaa", "词组", 20000);
    b.add("ggab", "单", 20000);
    let p = write_temp_file(dir.path(), "wild.dict", &b.build());
    let mut d2 = WubiDict::new();
    assert!(d2.open_file(&p, 0, 0));
    let wild = d2.lookup_wildcard("ggaz", 8);
    assert_eq!(wild.len(), 2);
    assert_eq!(wild[0].text, "单");
    assert_eq!(wild[0].flags & FLAG_SINGLE_CHAR, FLAG_SINGLE_CHAR);
    assert_eq!(wild[1].text, "词组");
}

#[test]
fn traditional_dedup_auto_commit_my_words_and_reverse_hints() {
    struct TradHintPinyin {
        raw: String,
    }
    impl Engine for TradHintPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            Preedit::default()
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            match self.raw.as_str() {
                "fa" => vec![Candidate::new("发")],
                "shurufa" => vec![Candidate::new("输入法")],
                _ => Vec::new(),
            }
        }
    }

    let dir = TempDir::new("trad_fixes");
    let mut b = make_standard_wubi_fixture();
    // 4-key code `ntcy` has both Simplified "发" and Traditional "發" -> collapses to 1 in Traditional mode.
    b.add("ntcy", "发", 45000);
    b.add("ntcy", "發", 30000);
    // 4-key colliding code `abce` has duplicates after S2T conversion too.
    b.add("abce", "中国", 50000);
    b.add("abce", "中國", 40000);
    b.add("abce", "笔", 35000);
    b.add("abce", "筆", 30000);
    // Distinct Traditional reverse code for "發" (`ntgc`) vs Simplified "发" (`v`).
    b.add("ntgc", "發", 42000);
    let dict_path = write_temp_file(dir.path(), "trad.dict", &b.build());

    // Traditional `zh_my_words.tsv` entry whose Traditional chars ("國", "筆") are NOT directly
    // in `ENTR`/`REVX` — must normalize via `dict.to_simplified` before `encode_phrase`.
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "中國五筆\tzhong guo wu bi\t1000\n",
    )
    .unwrap();

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(TradHintPinyin { raw: String::new() })),
        ..Default::default()
    });

    // 1. Traditional `zh_my_words.tsv` entry encoded via Simplified `中国五笔` -> `klgt`.
    type_str(&mut *e, "klgt");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "中國五筆");

    // 2. Simplified mode: `ntcy` has 2 distinct candidates ("发", "發"), so it does NOT auto-commit.
    type_str(&mut *e, "ntcy");
    assert!(e.composing());
    let simp_cands = e.candidates(5);
    assert_eq!(simp_cands.len(), 2);
    assert_eq!(simp_cands[0].text, "发");
    assert_eq!(simp_cands[1].text, "發");

    // Toggling Traditional mid-composition invalidates and deduplicates to 1 candidate ("發").
    e.set_alternate(true);
    let trad_mid = e.candidates(5);
    assert_eq!(trad_mid.len(), 1);
    assert_eq!(trad_mid[0].text, "發");
    e.clear();

    // 3. Traditional mode: typing `ntcy` auto-commits "發" on the 4th key!
    type_str(&mut *e, "ntcy");
    assert!(
        !e.composing(),
        "Traditional mode must auto-commit 4-key code that collapses to 1 unique Traditional text"
    );
    assert_eq!(e.take_commit(), "發");

    // 4. Multi-candidate list deduplicates after S2T conversion ("中國", "筆" — no duplicates).
    type_str(&mut *e, "abce");
    let trad_abce = e.candidates(10);
    let texts: Vec<&str> = trad_abce.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, vec!["中國", "筆"]);
    e.clear();

    // 5. Traditional `reverse_code_hint`: looks up Traditional display text first (`ntcy` or `ntgc`
    //    for `發`, NOT Simplified `v`), falls back to Simplified (`ltif` for `輸入法`).
    type_str(&mut *e, "zfa");
    let fa_cands = e.candidates(4);
    assert_eq!(fa_cands[0].text, "發");
    assert_eq!(fa_cands[0].comment, "ntgc");
    e.clear();

    // In Simplified mode, `zfa` shows Simplified short code `v`.
    e.set_alternate(false);
    type_str(&mut *e, "zfa");
    let fa_simp = e.candidates(4);
    assert_eq!(fa_simp[0].text, "发");
    assert_eq!(fa_simp[0].comment, "v");
    e.clear();

    e.set_alternate(true);
    type_str(&mut *e, "shurufa");
    let srf_cands = e.candidates(4);
    assert_eq!(srf_cands[0].text, "輸入法");
    assert_eq!(srf_cands[0].comment, "ltif");
    e.clear();
}

#[test]
fn ergonomics_home_end_quote_reset_and_select_char_digit_separator() {
    let (dir, dict_path) = setup_fixture("ergonomics");
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });

    // 1. HOME / END cursor movement while composing.
    type_str(&mut *e, "hlg");
    assert!(e.key(&Key::press(keysym::HOME, 0)));
    assert!(e.key(&Key::press(b'k' as u32, 0)));
    assert_eq!(e.input(), "khlg");
    assert_eq!(e.candidates(3)[0].text, "中国");
    assert!(e.key(&Key::press(keysym::END, 0)));
    assert!(e.key(&Key::press(K_BACKSPACE, 0)));
    assert_eq!(e.input(), "khl");
    e.clear();

    // 2. Quote parity resets on `clear()` and `set_context()`.
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");
    e.clear();
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");
    e.set_context("新上下文", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");

    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "‘");
    e.set_context("另一行", "", false);
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "‘");

    // 3. `select_character` (`[` / `]`) resets post-digit ASCII separator state.
    assert!(!e.key(&Key::press(b'3' as u32, 0)));
    type_str(&mut *e, "khlg");
    assert!(e.key(&Key::press(b'[' as u32, 0)));
    assert_eq!(e.take_commit(), "中");
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(
        e.take_commit(),
        "。",
        "select_character must reset digit separator so '.' emits full-width '。'"
    );
}

#[test]
fn sequential_auto_phrase_two_sightings_and_safe_discards() {
    let (dir, dict_path) = setup_fixture("auto_phrase");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });

    // Helper: commit "赛", "博", "打", "字" (4 contiguous Han commits -> encodes to "pfrp").
    let type_saibodazi = |eng: &mut dyn Engine| {
        type_str(eng, "pfjf"); // auto-commits "赛"
        type_str(eng, "fgef"); // auto-commits "博"
        type_str(eng, "rsh");
        eng.key(&Key::press(b' ' as u32, 0)); // commits "打"
        type_str(eng, "pbf");
        eng.key(&Key::press(b' ' as u32, 0)); // commits "字"
        assert_eq!(eng.take_commit(), "赛博打字");
    };

    // 1. First sighting flushed on punctuation `,` does NOT persist yet.
    type_saibodazi(&mut *e);
    assert!(e.key(&Key::press(b',' as u32, 0)));
    assert_eq!(e.take_commit(), "，");

    type_str(&mut *e, "pfrp");
    assert!(
        e.candidates(5).is_empty(),
        "1 sighting must NOT persist auto-phrase yet"
    );
    e.clear();

    // 2. Idle BackSpace mid-sequence discards the phrase buffer (never completes 2nd sighting).
    type_str(&mut *e, "pfjf");
    type_str(&mut *e, "fgef");
    let _ = e.take_commit();
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    type_str(&mut *e, "rsh");
    e.key(&Key::press(b' ' as u32, 0));
    type_str(&mut *e, "pbf");
    e.key(&Key::press(b' ' as u32, 0));
    let _ = e.take_commit();
    assert!(e.key(&Key::press(b',' as u32, 0)));
    let _ = e.take_commit();

    type_str(&mut *e, "pfrp");
    assert!(
        e.candidates(5).is_empty(),
        "idle BackSpace must discard in-progress auto-phrase buffer"
    );
    e.clear();

    // 3. Cursor move (`set_context`), Escape, and Latin switch discard without flushing.
    type_saibodazi(&mut *e);
    e.set_context("moved", "", false);
    type_saibodazi(&mut *e);
    type_str(&mut *e, "g");
    e.key(&Key::press(K_ESCAPE, 0));
    type_saibodazi(&mut *e);
    e.set_latin(true);
    e.set_latin(false);

    type_str(&mut *e, "pfrp");
    assert!(
        e.candidates(5).is_empty(),
        "set_context/Escape/Latin switch must discard buffer without flushing"
    );
    e.clear();

    // 4. Second clean sighting flushed on idle Enter persists "赛博打字" under "pfrp"!
    type_saibodazi(&mut *e);
    assert!(!e.key(&Key::press(K_RETURN, 0)));

    type_str(&mut *e, "pfrp");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "赛博打字");

    // 5. `forget()` clears both learned store and `seen_once` LRU.
    e.forget();
    type_saibodazi(&mut *e);
    assert!(!e.key(&Key::press(keysym::SPACE, 0)));
    // Only 1 sighting after forget() -> must NOT persist yet.
    type_str(&mut *e, "pfrp");
    assert!(e.candidates(5).is_empty());
    e.clear();

    // 6. Password field never records or learns auto-phrases.
    e.set_field(Field::Password);
    e.set_field(Field::Text);
    type_saibodazi(&mut *e);
    assert!(!e.key(&Key::press(keysym::SPACE, 0)));
    // Password transition cleared `seen_once`, so this is only sighting #1.
    type_str(&mut *e, "pfrp");
    assert!(e.candidates(5).is_empty());
    e.clear();

    // 7. Sequences longer than 4 Han chars overflow and never learn partial fragments.
    let type_five_chars = |eng: &mut dyn Engine| {
        type_str(eng, "pfjf"); // 赛
        type_str(eng, "fgef"); // 博
        type_str(eng, "rsh");
        eng.key(&Key::press(b' ' as u32, 0)); // 打
        type_str(eng, "pbf");
        eng.key(&Key::press(b' ' as u32, 0)); // 字
        type_str(eng, "g");
        eng.key(&Key::press(b' ' as u32, 0)); // 一
        let _ = eng.take_commit();
        assert!(eng.key(&Key::press(b',' as u32, 0)));
        let _ = eng.take_commit();
    };
    type_five_chars(&mut *e);
    type_five_chars(&mut *e);
    type_str(&mut *e, "pfrp");
    assert!(e.candidates(5).is_empty());
    e.clear();

    // 8. Phrase already in static dict ("中国" = "中" + "国") is never duplicated into learned store.
    for _ in 0..3 {
        type_str(&mut *e, "k");
        e.key(&Key::press(b' ' as u32, 0));
        type_str(&mut *e, "l");
        e.key(&Key::press(b' ' as u32, 0));
        let _ = e.take_commit();
        assert!(e.key(&Key::press(b',' as u32, 0)));
        let _ = e.take_commit();
    }
    e.save();
    let tsv = fs::read_to_string(user_dir.join("wb86_learned.tsv")).unwrap_or_default();
    assert!(
        !tsv.contains("\t中国\t"),
        "existing static dictionary phrase must not be duplicated into wb86_learned.tsv"
    );
}

#[test]
fn set_context_continuous_echo_preserves_quotes_and_auto_phrase_while_divergence_resets() {
    let (dir, dict_path) = setup_fixture("ctx_echo");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });

    // 1. Paired double and single quotes survive interleaved host `set_context` echoes
    //    (simulating Windows server_context / Wayland / IBus / Android surrounding-text updates).
    e.set_context("前文", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");
    e.set_context("前文“", "", false);
    type_str(&mut *e, "khlg");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "中国");
    e.set_context("前文“中国", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "”");

    e.set_context("前文“中国”", "", false);
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "‘");
    e.set_context("前文“中国”‘", "", false);
    type_str(&mut *e, "ggtt");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "五笔");
    e.set_context("前文“中国”‘五笔", "", false);
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "’");

    // Cursor jump into an unclosed quote syncs quote parity so next quote closes it;
    // cursor jump into unquoted text resets parity to opening quote.
    e.set_context("他说：“你好", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "”");
    e.set_context("完全无关的另一段", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");

    // 2. 2-sighting sequential auto-phrase survives continuous host `set_context` echoes
    //    between every single commit (full echoes, shorter trailing-window echoes, and
    //    initial host context arriving after a commit with no prior host context).
    let type_with_echoes = |eng: &mut dyn Engine, prefix: &str, shrink_after_second: bool| {
        let mut doc = prefix.to_owned();
        if !prefix.is_empty() && shrink_after_second {
            eng.set_context(&doc, "", false);
        }
        type_str(eng, "pfjf");
        let c = eng.take_commit();
        assert_eq!(c, "赛");
        doc.push_str(&c);
        eng.set_context(&doc, "", false);

        type_str(eng, "fgef");
        let c = eng.take_commit();
        assert_eq!(c, "博");
        doc.push_str(&c);
        if shrink_after_second {
            // Simulate host switching to a shorter trailing window and keeping that window.
            doc = "赛博".to_owned();
        }
        eng.set_context(&doc, "", false);

        type_str(eng, "rsh");
        eng.key(&Key::press(b' ' as u32, 0));
        let c = eng.take_commit();
        assert_eq!(c, "打");
        doc.push_str(&c);
        eng.set_context(&doc, "", false);

        type_str(eng, "pbf");
        eng.key(&Key::press(b' ' as u32, 0));
        let c = eng.take_commit();
        assert_eq!(c, "字");
        doc.push_str(&c);
        eng.set_context(&doc, "", false);

        assert!(eng.key(&Key::press(b',' as u32, 0)));
        assert_eq!(eng.take_commit(), "，");
    };

    type_with_echoes(&mut *e, "日志：", true);
    type_str(&mut *e, "pfrp");
    assert!(e.candidates(5).is_empty(), "1st sighting must not persist");
    e.clear();

    // Divergent cursor jump or active selection still discards the in-progress buffer.
    type_str(&mut *e, "pfjf");
    type_str(&mut *e, "fgef");
    let _ = e.take_commit();
    e.set_context("赛博", "", true); // active selection -> discard
    type_str(&mut *e, "rsh");
    e.key(&Key::press(b' ' as u32, 0));
    type_str(&mut *e, "pbf");
    e.key(&Key::press(b' ' as u32, 0));
    let _ = e.take_commit();
    assert!(e.key(&Key::press(b',' as u32, 0)));
    let _ = e.take_commit();
    type_str(&mut *e, "pfrp");
    assert!(
        e.candidates(5).is_empty(),
        "selection=true must discard in-progress auto-phrase buffer"
    );
    e.clear();

    // Second clean sighting (first host echo arrives right after commit 1 with no prior host
    // context, then continuous echoes) persists "赛博打字" under "pfrp"!
    type_with_echoes(&mut *e, "再输一次：", false);
    type_str(&mut *e, "pfrp");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "赛博打字");

    // 3. Left-extended context jump after host context is already known (e.g. "你好" -> "他说：“你好")
    //    must NOT be treated as a continuous echo: quote parity reconciles to closing `”` and
    //    any in-progress auto-phrase matching the suffix is discarded.
    e.forget();
    e.set_context("你好", "", false);
    e.set_context("他说：“你好", "", false);
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(
        e.take_commit(),
        "”",
        "left-extended set_context containing opening `“` must reconcile quote parity to closing `”`"
    );

    // Same check with an in-progress 1-commit auto-phrase matching the suffix ("赛"):
    // first prime 1 sighting of "赛博", then verify a left-extended context jump discards
    // the buffered "赛" so "博," does NOT complete a 2nd sighting of "赛博".
    let type_saibo = |eng: &mut dyn Engine| {
        type_str(eng, "pfjf");
        type_str(eng, "fgef");
        assert_eq!(eng.take_commit(), "赛博");
        assert!(eng.key(&Key::press(b',' as u32, 0)));
        assert_eq!(eng.take_commit(), "，");
    };
    type_saibo(&mut *e); // sighting #1 of "赛博" (code "pffg")
    e.set_context("前", "", false); // host context established
    type_str(&mut *e, "pfjf"); // commit "赛" -> context_before = "前赛", auto_phrase.buf = "赛"
    assert_eq!(e.take_commit(), "赛");
    // Cursor jumps to another location ending in the same suffix "前赛" with left-extended text:
    e.set_context("他说：“前赛", "", false);
    type_str(&mut *e, "fgef"); // commit "博"
    assert_eq!(e.take_commit(), "博");
    assert!(e.key(&Key::press(b',' as u32, 0)));
    assert_eq!(e.take_commit(), "，");
    // Because "赛" was discarded on the left-extended jump, "赛博" ("pffg") must NOT be learned!
    type_str(&mut *e, "pffg");
    assert!(
        e.candidates(5).is_empty(),
        "left-extended context jump after known host context must discard in-progress auto-phrase"
    );
    e.clear();
}

#[test]
fn traditional_reverse_code_hints_resolve_real_wb86_phrases() {
    struct PhrasePinyin {
        raw: String,
    }
    impl Engine for PhrasePinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            Preedit::default()
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            let word = match self.raw.as_str() {
                "zhongguo" => "中国",
                "xuexi" => "学习",
                "diannao" => "电脑",
                "dianhua" => "电话",
                "wangluo" => "网络",
                "fazhan" => "发展",
                _ => return Vec::new(),
            };
            vec![Candidate::new(word)]
        }
    }

    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let mut dict = WubiDict::new();
    assert!(dict.open_file(&real_dict, 0, 0));

    let dir = TempDir::new("trad_real_hints");
    let mut e = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(PhrasePinyin { raw: String::new() })),
        ..Default::default()
    });
    e.set_alternate(true);

    for (py, simp, expected_trad) in [
        ("zhongguo", "中国", "中國"),
        ("zxuexi", "学习", "學習"),
        ("zdiannao", "电脑", "電腦"),
        ("zdianhua", "电话", "電話"),
        ("zwangluo", "网络", "網絡"),
        ("zfazhan", "发展", "發展"),
    ] {
        type_str(&mut *e, py);
        let cands = e.candidates(4);
        assert_eq!(cands[0].text, expected_trad, "py={py}");
        let hint = &cands[0].comment;
        assert!(
            is_valid_wubi_code(hint),
            "expected valid Wubi hint for {simp}, got {hint:?}"
        );
        let exact = dict.lookup_exact(hint, 64);
        assert!(
            exact.iter().any(|m| m.text == simp),
            "Traditional hint `{hint}` for `{expected_trad}` (`{simp}`) did not resolve back to `{simp}` in wb86.dict; got {:?}",
            exact.iter().map(|m| m.text).collect::<Vec<_>>()
        );
        e.clear();
    }
}

#[test]
fn single_key_vowel_short_codes_commit_on_apostrophe_while_multi_char_keeps_separator() {
    struct AposPinyin {
        raw: String,
    }
    impl Engine for AposPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (k.sym == b'\'' as u32 || (b'a' as u32..=b'z' as u32).contains(&k.sym))
            {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            Preedit::default()
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            if self.raw == "xi'an" {
                vec![Candidate::new("西安")]
            } else {
                Vec::new()
            }
        }
    }

    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let dir = TempDir::new("single_vowel_apos");
    let mut e = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(AposPinyin { raw: String::new() })),
        ..Default::default()
    });

    // 1-key 简码 `e`, `a`, `o` + `'` must commit candidate #1 + `‘`, never swallow `'` into preedit.
    for (key, expected) in [("e", "有‘"), ("a", "工‘"), ("o", "为‘")] {
        e.clear();
        type_str(&mut *e, key);
        assert!(e.key(&Key::press(b'\'' as u32, 0)));
        assert!(
            !e.composing(),
            "1-key `{key}'` must commit, not stay composing"
        );
        assert_eq!(e.take_commit(), expected, "key={key}");
    }

    // Multi-letter syllable separators `xi'an` and `zxi'an` stay intact.
    for query in ["xi'an", "zxi'an"] {
        e.clear();
        type_str(&mut *e, query);
        assert!(e.composing(), "expected {query} to stay composing");
        assert_eq!(e.candidates(4)[0].text, "西安", "query={query}");
    }
}

#[test]
fn traditional_pagination_across_s2t_dedup_reaches_all_tail_candidates() {
    // 1. Real wb86.dict wildcard `azj`: S2T dedup collapses `萤`/`螢` inside the first page window.
    //    Paging at page_size=6 must reach past the dedup boundary without stopping early.
    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let dir = TempDir::new("trad_paging");
    let mut e = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        ..Default::default()
    });
    e.set_alternate(true);
    type_str(&mut *e, "azj");

    let all_trad = e.candidates(1000);
    assert!(
        all_trad.len() >= 26,
        "expected >=26 unique Traditional wildcard candidates for azj, got {}",
        all_trad.len()
    );
    e.clear();

    type_str(&mut *e, "azj");
    let mut paged = Vec::new();
    for _ in 0..200 {
        let pg = e.page();
        for item in &pg.items {
            paged.push(item.text.clone());
        }
        if !pg.has_next {
            break;
        }
        e.change_page(true);
    }
    assert_eq!(
        paged.len(),
        all_trad.len(),
        "Traditional wildcard pagination must reach every deduplicated candidate"
    );
    for (got, want) in paged.iter().zip(all_trad.iter()) {
        assert_eq!(got, &want.text);
    }

    // 2. Exact 27-raw / 1-S2T-dup wildcard fixture (mirrors 25-raw -> 24-dedup boundary at page 4):
    //    Without iterative budget growth, page 4 sees candidate_at(24) == None and hides items 25-26.
    let mut bw = MiniWubiDictBuilder::default();
    bw.add_s2t_char("萤", "螢");
    bw.add("aajj", "萤", 60000);
    bw.add("abjj", "螢", 59000);
    for i in 0..25 {
        let c2 = (b'c' + (i % 20) as u8) as char;
        let code = format!("a{c2}jj");
        bw.add(&code, &format!("野{i:02}"), 58000 - (i as u16) * 100);
    }
    let pw = write_temp_file(dir.path(), "trad_wild27.dict", &bw.build());
    let mut ew = make_wubi(WubiPaths {
        dict_file: pw,
        ..Default::default()
    });
    ew.set_alternate(true);
    type_str(&mut *ew, "azjj");
    let mut wild_paged = Vec::new();
    for _ in 0..20 {
        let pg = ew.page();
        for item in &pg.items {
            wild_paged.push(item.text.clone());
        }
        if !pg.has_next {
            break;
        }
        ew.change_page(true);
    }
    // 1 ("螢" deduped from "萤"+"螢") + 25 ("野00".."野24") = 26 unique Traditional items across 5 pages.
    assert_eq!(
        wild_paged.len(),
        26,
        "Traditional wildcard pagination must not stop at 24 after 1 S2T dedup"
    );

    // 3. Fixture prefix completion with S2T duplicates inside the first 24 entries.
    let mut b = MiniWubiDictBuilder::default();
    b.add("a", "工", 60000);
    b.add_s2t_char("发", "發");
    b.add_s2t_char("国", "國");
    b.add("aab", "发", 59000);
    b.add("aac", "發", 58500);
    b.add("aad", "国", 58000);
    b.add("aae", "國", 57500);
    for i in 0..26 {
        let code = format!(
            "a{}{}",
            (b'b' + (i / 13) as u8) as char,
            (b'a' + (i % 13) as u8) as char
        );
        b.add(&code, &format!("词{i:02}"), 50000 - (i as u16) * 100);
    }
    let p = write_temp_file(dir.path(), "trad_pref.dict", &b.build());
    let mut ep = make_wubi(WubiPaths {
        dict_file: p,
        ..Default::default()
    });
    ep.set_alternate(true);
    type_str(&mut *ep, "a");
    let mut pref_paged = Vec::new();
    for _ in 0..20 {
        let pg = ep.page();
        for item in &pg.items {
            pref_paged.push(item.text.clone());
        }
        if !pg.has_next {
            break;
        }
        ep.change_page(true);
    }
    // 1 ("工") + 2 deduplicated ("發", "國") + 26 ("词00".."词25") = 29 unique Traditional items.
    assert_eq!(pref_paged.len(), 29);
}

#[test]
fn script_toggle_resets_out_of_range_highlight_and_my_word_auto_phrase_dedup_and_modifiers() {
    let dir = TempDir::new("toggle_myword_mod");
    let mut b = make_standard_wubi_fixture();
    b.add("ntcy", "发", 45000);
    b.add("ntcy", "發", 30000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "中國五筆\tzhong guo wu bi\t1000\n",
    )
    .unwrap();

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });

    // 1. Highlight index 1 on `ntcy`, toggle Traditional via `set_alternate`, then press Space.
    type_str(&mut *e, "ntcy");
    assert_eq!(e.candidates(4).len(), 2);
    e.highlight_at(1);
    assert_eq!(e.highlighted(), 1);
    e.set_alternate(true);
    assert_eq!(e.highlighted(), 0);
    assert!(e.key(&Key::press(keysym::SPACE, 0)));
    assert_eq!(
        e.take_commit(),
        "發",
        "Space after Traditional toggle must commit rank 0, not clear due to stale highlight"
    );

    // Same when toggling Traditional via `apply_settings`.
    e.set_alternate(false);
    type_str(&mut *e, "ntcy");
    e.highlight_at(1);
    assert_eq!(e.highlighted(), 1);
    let trad_settings = Settings {
        traditional: Some(true),
        ..Settings::default()
    };
    e.apply_settings(&trad_settings, true);
    assert_eq!(e.highlighted(), 0);
    assert!(e.key(&Key::press(keysym::SPACE, 0)));
    assert_eq!(e.take_commit(), "發");
    e.set_alternate(false);

    // 2. Traditional `zh_my_words.tsv` ("中國五筆") must NOT be duplicated into `wb86_learned.tsv`
    //    when typing Simplified "中" + "国" + "五" + "笔" + `,` twice via AutoPhraseTracker.
    for _ in 0..2 {
        type_str(&mut *e, "k");
        e.key(&Key::press(keysym::SPACE, 0));
        type_str(&mut *e, "l");
        e.key(&Key::press(keysym::SPACE, 0));
        type_str(&mut *e, "gg");
        e.key(&Key::press(keysym::SPACE, 0));
        type_str(&mut *e, "tt");
        e.key(&Key::press(keysym::SPACE, 0));
        assert_eq!(e.take_commit(), "中国五笔");
        assert!(e.key(&Key::press(b',' as u32, 0)));
        assert_eq!(e.take_commit(), "，");
    }
    e.save();
    let tsv = fs::read_to_string(user_dir.join("wb86_learned.tsv")).unwrap_or_default();
    assert!(
        !tsv.contains("\t中国五笔\t"),
        "Traditional zh_my_words entry must prevent duplicate auto-phrase learning: {tsv}"
    );
    type_str(&mut *e, "klgt");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "中國五筆");

    // 3. Bare modifier keys (Shift, Ctrl) must NOT reset digit separator or discard auto-phrase.
    assert!(!e.key(&Key::press(b'3' as u32, 0)));
    assert!(!e.key(&Key::press(keysym::SHIFT_L, 0)));
    assert!(!e.key(&Key::press(keysym::CONTROL_L, 0)));
    assert!(e.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(
        e.take_commit(),
        ".",
        "bare modifier keys must not reset post-digit ASCII separator"
    );

    for _ in 0..2 {
        type_str(&mut *e, "pfjf");
        assert!(!e.key(&Key::press(keysym::SHIFT_L, 0)));
        type_str(&mut *e, "fgef");
        assert!(!e.key(&Key::press(keysym::CONTROL_L, 0)));
        type_str(&mut *e, "rsh");
        e.key(&Key::press(keysym::SPACE, 0));
        type_str(&mut *e, "pbf");
        e.key(&Key::press(keysym::SPACE, 0));
        assert_eq!(e.take_commit(), "赛博打字");
        assert!(e.key(&Key::press(b',' as u32, 0)));
        assert_eq!(e.take_commit(), "，");
    }
    type_str(&mut *e, "pfrp");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "赛博打字");
}

#[test]
fn pure_wubi_mode_live_toggle_disables_and_restores_pinyin_fallback() {
    struct LiveTogglePinyin {
        raw: String,
    }
    impl Engine for LiveTogglePinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (k.sym == b'\'' as u32 || (b'a' as u32..=b'z' as u32).contains(&k.sym))
            {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            let mut p = Preedit::default();
            if !self.raw.is_empty() {
                p.segments.push(Segment::new(self.raw.clone(), true, true));
            }
            p
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            let items: &[&str] = match self.raw.as_str() {
                "geng" => &["更", "耕"],
                "wang" => &["王", "网"],
                "ni" => &["你", "尼"],
                "nihao" => &["你好", "拟好"],
                "zhao" => &["找", "照"],
                "xi'an" => &["西安"],
                _ => &[],
            };
            items.iter().map(|s| Candidate::new(*s)).collect()
        }
        fn to_traditional(&self, s: &str) -> String {
            s.replace('体', "體")
        }
        fn to_simplified(&self, s: &str) -> String {
            s.replace('體', "体")
        }
        fn char_readings(&self, cp: char) -> Vec<String> {
            if cp == '体' {
                vec!["ti".into()]
            } else {
                Vec::new()
            }
        }
    }

    let dir = TempDir::new("pure_wubi_toggle");
    let mut b = make_standard_wubi_fixture();
    b.add("geng", "表情", 48000);
    b.add("ahao", "表针", 22000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(LiveTogglePinyin { raw: String::new() })),
        ..Default::default()
    });

    // 1. Default Hybrid mode: `geng` and `wang` defer 4th-key auto-commit and show Pinyin 混输;
    //    `z` aux mentions Pinyin; `zhao`, `znihao`, `nihao`, and `xi'an` route to Pinyin fallback.
    type_str(&mut *e, "geng");
    assert!(
        e.composing(),
        "hybrid mode must defer 4-key single-syllable `geng`"
    );
    let geng_hybrid = e.candidates(5);
    assert_eq!(geng_hybrid[0].text, "表情");
    assert!(geng_hybrid.iter().any(|c| c.text == "更"));
    e.clear();

    type_str(&mut *e, "wang");
    assert!(
        e.composing(),
        "hybrid mode must defer 4-key single-syllable `wang`"
    );
    let wang_hybrid = e.candidates(5);
    assert_eq!(wang_hybrid[0].text, "佢");
    assert!(wang_hybrid.iter().any(|c| c.text == "王"));
    e.clear();

    type_str(&mut *e, "z");
    assert_eq!(e.aux(), "z: 万能键 / 拼音");
    e.clear();

    type_str(&mut *e, "zhao");
    assert_eq!(e.candidates(4)[0].text, "找");
    e.clear();

    type_str(&mut *e, "nihao");
    assert_eq!(e.candidates(4)[0].text, "你好");
    e.clear();

    // 2. Live-toggle to Pure Wubi (`wubi_pinyin_fallback = Some(false)`):
    let pure = Settings {
        wubi_pinyin_fallback: Some(false),
        ..Settings::default()
    };
    e.apply_settings(&pure, true);

    // 4-key single-syllable codes (`geng`, `wang`) auto-commit immediately on the 4th key.
    type_str(&mut *e, "geng");
    assert!(!e.composing(), "pure Wubi must auto-commit unique `geng`");
    assert_eq!(e.take_commit(), "表情");

    type_str(&mut *e, "wang");
    assert!(!e.composing(), "pure Wubi must auto-commit unique `wang`");
    assert_eq!(e.take_commit(), "佢");

    // 2-key exact Wubi code (`ni` -> `快`) must NOT append secondary Pinyin 混输 (`你`/`尼`).
    type_str(&mut *e, "ni");
    let ni_pure = e.candidates(10);
    assert_eq!(ni_pure[0].text, "快");
    assert!(
        !ni_pure.iter().any(|c| c.text == "你" || c.text == "尼"),
        "pure Wubi must not include secondary Pinyin candidates on `ni`: {ni_pure:?}"
    );
    e.clear();

    // `z` is strictly Wubi wildcard: aux drops "/ 拼音", `zhao` matches wildcard `ahao` ("表针"),
    // and `znihao` does NOT route to Pinyin.
    type_str(&mut *e, "z");
    assert_eq!(e.aux(), "z: 万能键");
    e.clear();

    type_str(&mut *e, "zhao");
    let zhao_pure = e.candidates(5);
    assert!(!zhao_pure.is_empty());
    assert_eq!(zhao_pure[0].text, "表针");
    assert_eq!(zhao_pure[0].comment, "ahao");
    assert!(
        !zhao_pure.iter().any(|c| c.text == "找"),
        "pure Wubi must treat `zhao` purely as wildcard: {zhao_pure:?}"
    );
    e.clear();

    // 5-letter Pinyin query `nihao` does not stay in Pinyin fallback: 5th key resets to `"o"`.
    type_str(&mut *e, "nihao");
    assert_eq!(e.input(), "o");
    assert!(!e.candidates(5).iter().any(|c| c.text == "你好"));
    e.clear();

    // Apostrophe `'` is NOT stolen as Pinyin separator in Pure Wubi.
    type_str(&mut *e, "ni");
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "快‘");

    // Underlying `pinyin_fallback` stays alive internally for S2T/T2S and `char_readings`.
    assert_eq!(e.to_traditional("体"), "體");
    assert_eq!(e.to_simplified("體"), "体");
    assert_eq!(e.char_readings('体'), vec!["ti".to_owned()]);

    // 3. Live-toggle back to Hybrid (`wubi_pinyin_fallback = None` default AND `Some(true)`):
    e.apply_settings(&Settings::default(), true);

    type_str(&mut *e, "geng");
    assert!(
        e.composing(),
        "toggling back to hybrid must restore 4-key deferral for `geng`"
    );
    assert!(e.candidates(5).iter().any(|c| c.text == "更"));
    e.clear();

    type_str(&mut *e, "z");
    assert_eq!(e.aux(), "z: 万能键 / 拼音");
    e.clear();

    type_str(&mut *e, "nihao");
    assert_eq!(e.candidates(4)[0].text, "你好");
    e.clear();

    type_str(&mut *e, "xi'an");
    assert_eq!(e.candidates(4)[0].text, "西安");
    e.clear();

    // 4. Verify live Pure-Wubi toggle against real `data/wubi/wb86.dict` for `geng` and `wang`.
    let real_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/wubi/wb86.dict");
    assert!(real_dict.is_file());
    let mut real_e = make_wubi(WubiPaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: dir.path().join("user_real").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(LiveTogglePinyin { raw: String::new() })),
        ..Default::default()
    });
    // Hybrid defers `geng` and `wang`; Pure-Wubi auto-commits both immediately on the 4th key.
    for code in ["geng", "wang"] {
        type_str(&mut *real_e, code);
        assert!(real_e.composing(), "real dict hybrid must defer `{code}`");
        real_e.clear();
    }
    real_e.apply_settings(&pure, true);
    for (code, expected) in [("geng", "表情"), ("wang", "佢")] {
        type_str(&mut *real_e, code);
        assert!(
            !real_e.composing(),
            "real dict pure Wubi must auto-commit `{code}`"
        );
        assert_eq!(real_e.take_commit(), expected, "code={code}");
    }
    real_e.apply_settings(&Settings::default(), true);
    type_str(&mut *real_e, "geng");
    assert!(
        real_e.composing(),
        "real dict hybrid toggle back must defer `geng` again"
    );
    real_e.clear();
}

#[test]
fn dynamic_freq_opt_in_reorders_multi_key_collisions_preserves_one_key_and_supports_reset() {
    let dir = TempDir::new("dynamic_freq");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let mut b = make_standard_wubi_fixture();
    // Add 2-key and 3-key collisions so we cover 1-key, 2-key, 3-key, and 4-key codes.
    b.add("wq", "您", 40000);
    b.add("wq", "休", 30000);
    b.add("khl", "中轴", 7000);
    b.add("khl", "中立", 6000);
    // Add a separate 4-key collision code that also has an explicit My Word at rank 0.
    b.add("pfrp", "赛博", 40000);
    b.add("pfrp", "赛跑", 30000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    // Explicit My Word ("赛博打字" -> auto-encoded `pfrp`) must stay pinned at rank 0.
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "赛博打字\tsai bo da zi\t1000\n",
    )
    .unwrap();

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path.clone(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });

    // 1. Enable opt-in dynamic frequency (`wubi_dynamic_freq = Some(true)`).
    let dyn_on = Settings {
        wubi_dynamic_freq: Some(true),
        ..Settings::default()
    };
    e.apply_settings(&dyn_on, true);

    // 1-key 简码 (`g`: 一, 王, 于) must NEVER reorder even when `dynamic_freq == true`.
    type_str(&mut *e, "g");
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "王");
    type_str(&mut *e, "g");
    let g_cands = e.candidates(3);
    assert_eq!(g_cands[0].text, "一");
    assert_eq!(g_cands[1].text, "王");
    e.clear();

    // 2-key collision (`wq`: 你, 您, 休): picking #2 promotes 您 to rank 0 with `learned == false`.
    type_str(&mut *e, "wq");
    let wq_before = e.candidates(3);
    assert_eq!(
        wq_before
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["你", "您", "休"]
    );
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "您");
    type_str(&mut *e, "wq");
    let wq_after = e.candidates(3);
    assert_eq!(
        wq_after.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["您", "你", "休"]
    );
    assert!(
        !wq_after[0].learned,
        "dynamically promoted static entry must keep Candidate.learned == false"
    );
    e.clear();

    // 3-key collision (`khl`: 盅, 中轴, 中立): picking #2 promotes 中轴 to rank 0.
    type_str(&mut *e, "khl");
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "中轴");
    type_str(&mut *e, "khl");
    let khl_after = e.candidates(3);
    assert_eq!(khl_after[0].text, "中轴");
    assert_eq!(khl_after[1].text, "盅");
    assert!(!khl_after[0].learned);
    e.clear();

    // 4-key collision (`ggtt`: 五笔, 来来往往, 开玩笑): verify `(commits desc, last_time desc)`.
    // Pick 来来往往 once (commits=1, t1) -> rank 0.
    type_str(&mut *e, "ggtt");
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "来来往往");
    type_str(&mut *e, "ggtt");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["来来往往", "五笔", "开玩笑"]
    );
    // Pick 开玩笑 once (commits=1, t2 > t1) -> ties on commits=1, newer last_time puts 开玩笑 first.
    e.key(&Key::press(b'3' as u32, 0));
    assert_eq!(e.take_commit(), "开玩笑");
    type_str(&mut *e, "ggtt");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["开玩笑", "来来往往", "五笔"]
    );
    // Pick 来来往往 a 2nd time (commits=2, t3) -> commits=2 wins rank 0.
    e.key(&Key::press(b'2' as u32, 0));
    assert_eq!(e.take_commit(), "来来往往");
    // Now pick 五笔 once (commits=1, t4 > t3): commits desc must keep 来来往往 (commits=2) at #1,
    // while last_time desc puts 五笔 (commits=1, t4) ahead of 开玩笑 (commits=1, t2).
    type_str(&mut *e, "ggtt");
    e.key(&Key::press(b'3' as u32, 0));
    assert_eq!(e.take_commit(), "五笔");
    type_str(&mut *e, "ggtt");
    let ggtt_ranked = e.candidates(3);
    assert_eq!(
        ggtt_ranked
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["来来往往", "五笔", "开玩笑"]
    );
    assert!(
        ggtt_ranked.iter().all(|c| !c.learned),
        "static dictionary candidates must never expose learned badge"
    );
    e.clear();

    // Prefix completions (`gg`) and wildcards (`ggtz`) must keep `learned == false` on boosted
    // static entries instead of leaking `wb86_learned` entries as learned prefix/wildcard rows.
    type_str(&mut *e, "gg");
    let gg_pref = e.candidates(12);
    assert!(
        gg_pref
            .iter()
            .filter(|c| c.text == "来来往往")
            .all(|c| !c.learned),
        "prefix completions must not mark static boosted words as learned: {gg_pref:?}"
    );
    e.clear();
    type_str(&mut *e, "ggtz");
    let ggtz_wild = e.candidates(12);
    assert!(
        ggtz_wild
            .iter()
            .filter(|c| c.text == "来来往往")
            .all(|c| !c.learned),
        "wildcards must not mark static boosted words as learned: {ggtz_wild:?}"
    );
    e.clear();

    // Explicit My Word on `pfrp` ("赛博打字") stays pinned at rank 0 even after promoting `赛跑`.
    type_str(&mut *e, "pfrp");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["赛博打字", "赛博", "赛跑"]
    );
    e.key(&Key::press(b'3' as u32, 0));
    assert_eq!(e.take_commit(), "赛跑");
    type_str(&mut *e, "pfrp");
    let pfrp_after = e.candidates(3);
    assert_eq!(
        pfrp_after
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["赛博打字", "赛跑", "赛博"]
    );
    assert!(pfrp_after[0].learned);
    assert!(!pfrp_after[1].learned);
    e.clear();

    // 2. Toggling `dynamic_freq` OFF immediately restores fixed dictionary order even though
    //    `wb86_learned.tsv` still holds prior picks.
    e.save();
    let tsv = fs::read_to_string(user_dir.join("wb86_learned.tsv")).unwrap();
    assert!(tsv.contains("ggtt\t来来往往\t2\t"));
    assert!(!tsv.contains("\n\tg\t") && !tsv.contains("\ng\t"));

    e.apply_settings(&Settings::default(), true);
    type_str(&mut *e, "wq");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["你", "您", "休"]
    );
    e.clear();
    type_str(&mut *e, "ggtt");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["五笔", "来来往往", "开玩笑"]
    );
    e.clear();

    // 3. Reloading a fresh engine with `dynamic_freq == true` restores persisted promotions, and
    //    `Ctrl+Delete` on a dynamically promoted static entry removes its boost.
    let mut e2 = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        ..Default::default()
    });
    e2.apply_settings(&dyn_on, true);
    type_str(&mut *e2, "ggtt");
    assert_eq!(
        e2.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["来来往往", "五笔", "开玩笑"]
    );
    // Ctrl+Delete on highlighted rank-0 promoted static entry `来来往往` removes its boost.
    assert!(e2.key(&Key::press(K_DELETE, modifier::CTRL)));
    assert_eq!(
        e2.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["五笔", "开玩笑", "来来往往"]
    );
    // Removing remaining boosts (`五笔` at index 0, then `开玩笑` at index 0) restores full default
    // table order `["五笔", "来来往往", "开玩笑"]`.
    assert!(e2.key(&Key::press(K_DELETE, modifier::CTRL)));
    assert_eq!(e2.candidates(3)[0].text, "开玩笑");
    assert!(e2.key(&Key::press(K_DELETE, modifier::CTRL)));
    assert_eq!(
        e2.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["五笔", "来来往往", "开玩笑"]
    );
    e2.clear();
}

#[test]
fn dynamic_freq_ignores_hybrid_pinyin_picks_duplicate_rows_and_preserves_4key_suffix_max() {
    struct HybridCollisionPinyin {
        raw: String,
    }
    impl Engine for HybridCollisionPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            let mut p = Preedit::default();
            if !self.raw.is_empty() {
                p.segments.push(Segment::new(self.raw.clone(), true, true));
            }
            p
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            match self.raw.as_str() {
                "lailaiwangwang" => vec![Candidate::new("来来往往")],
                _ => Vec::new(),
            }
        }
    }

    let dir = TempDir::new("dynamic_freq_guards");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let mut b = make_standard_wubi_fixture();
    // Duplicate rows for a single static word on `dupl` (exact_count == 2, distinct texts == 1).
    b.add("dupl", "重复词", 10000);
    b.add("dupl", "重复词", 9000);
    // Low-frequency 4-key static collision code `krlg` where both static entries sit below
    // `learned_effective_freq(1) == 21000`.
    b.add("krlg", "稀词甲", 5000);
    b.add("krlg", "稀词乙", 4000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(HybridCollisionPinyin { raw: String::new() })),
        ..Default::default()
    });
    let dyn_on = Settings {
        wubi_dynamic_freq: Some(true),
        ..Settings::default()
    };
    e.apply_settings(&dyn_on, true);

    // 1. Picking a static Wubi collision word via hybrid Pinyin fallback must NOT promote it.
    type_str(&mut *e, "lailaiwangwang");
    assert_eq!(e.candidates(3)[0].text, "来来往往");
    e.key(&Key::press(b' ' as u32, 0));
    assert_eq!(e.take_commit(), "来来往往");

    type_str(&mut *e, "ggtt");
    assert_eq!(
        e.candidates(3)
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        vec!["五笔", "来来往往", "开玩笑"],
        "hybrid Pinyin pick must not promote static Wubi entry under dynamic_freq"
    );
    e.clear();

    // 2. Duplicate rows for a single static word (`dupl`) do not qualify as a collision.
    type_str(&mut *e, "dupl");
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "重复词");
    e.save();
    let tsv = fs::read_to_string(user_dir.join("wb86_learned.tsv")).unwrap_or_default();
    assert!(
        !tsv.contains("dupl\t重复词"),
        "duplicate dictionary rows for one text must not record dynamic boost: {tsv}"
    );
    assert!(
        !tsv.contains("ggtt\t来来往往"),
        "hybrid Pinyin pick must not write static boost to wb86_learned.tsv: {tsv}"
    );

    // 3. Promoted low-freq 4-key static entry keeps `f.max(learned_effective_freq(commits))`
    //    in 4-key `suffix_max` merge so a 1-commit novel learned word does not outrank a
    //    2-commit promoted static collision.
    e.learn("krlg", "中打国"); // novel learned word with commits = 1 (eff_freq = 21000)
                               // Pick static collision `稀词乙` twice via Wubi (commits = 2 -> eff_freq = 24000 > 21000).
    for _ in 0..2 {
        type_str(&mut *e, "krlg");
        let idx = e
            .candidates(5)
            .iter()
            .position(|c| c.text == "稀词乙")
            .expect("稀词乙 candidate");
        e.select_at(idx as i32);
        assert_eq!(e.take_commit(), "稀词乙");
    }
    type_str(&mut *e, "krlg");
    let ranked = e.candidates(5);
    assert_eq!(
        ranked[0].text, "稀词乙",
        "2-commit promoted static entry must outrank 1-commit novel learned word: {ranked:?}"
    );
    assert_eq!(ranked[1].text, "中打国");
    assert_eq!(ranked[2].text, "稀词甲");
    e.clear();
}

#[test]
fn wave1_tab_quotes_lone_z_mid_code_edit_and_apostrophe_cursor() {
    struct AposAndEmojiPinyin {
        raw: String,
    }
    impl Engine for AposAndEmojiPinyin {
        fn key(&mut self, k: &Key) -> bool {
            if !k.release && ((b'a' as u32..=b'z' as u32).contains(&k.sym) || k.sym == b'\'' as u32)
            {
                self.raw.push(k.sym as u8 as char);
                return true;
            }
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            let mut p = Preedit::default();
            if !self.raw.is_empty() {
                let shown = self.raw.replace('\'', " ");
                p.segments.push(Segment::new(shown, true, true));
            }
            p
        }
        fn composing(&mut self) -> bool {
            !self.raw.is_empty()
        }
        fn flush(&mut self) {
            self.raw.clear();
        }
        fn clear(&mut self) {
            self.raw.clear();
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _: bool) {}
        fn candidates(&mut self, _max: i32) -> Vec<Candidate> {
            match self.raw.as_str() {
                "xi'an" => vec![Candidate::new("西安")],
                "xi'an'yue" => vec![Candidate::new("西安月")],
                "nihao" => vec![Candidate::new("你好"), Candidate::new("👋")],
                "wubi" => vec![Candidate::new("无比")],
                _ => Vec::new(),
            }
        }
        fn to_traditional(&self, s: &str) -> String {
            s.replace('体', "體")
        }
        fn to_simplified(&self, s: &str) -> String {
            s.replace('體', "体")
        }
    }

    let dir = TempDir::new("wave1_editing");
    let mut b = make_standard_wubi_fixture();
    b.add("wubi", "五毕", 40000);
    b.add("wubi", "五币", 35000);
    // Wildcard entries matching `zh`, `zzh`, `zab`, `zaf`.
    b.add("gh", "工上", 30000);
    b.add("aah", "工目", 25000);
    b.add("aab", "工子", 25000);
    b.add("aaf", "工十", 25000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: dir.path().join("user").to_string_lossy().into_owned(),
        pinyin_fallback: Some(Box::new(AposAndEmojiPinyin { raw: String::new() })),
        ..Default::default()
    });

    // 1. Tab / KP_Tab / Shift+Tab / ISO_Left_Tab during active composition are consumed and move highlight without leaking `\t`.
    type_str(&mut *e, "khlg");
    assert_eq!(e.highlighted(), 0);
    assert!(e.key(&Key::press(keysym::TAB, 0)));
    assert_eq!(e.highlighted(), 1);
    assert!(e.key(&Key::press(keysym::TAB, modifier::SHIFT)));
    assert_eq!(e.highlighted(), 0);
    assert!(e.key(&Key::press(0xff89, 0))); // KP_Tab
    assert_eq!(e.highlighted(), 1);
    assert!(e.key(&Key::press(0xfe20, 0))); // ISO_Left_Tab
    assert_eq!(e.highlighted(), 0);
    assert!(e.composing());
    assert_eq!(e.take_commit(), "");
    e.clear();

    // Lone `z` + Tab is also consumed without leaking `\t`.
    type_str(&mut *e, "z");
    assert!(e.key(&Key::press(keysym::TAB, 0)));
    assert!(e.composing());
    assert_eq!(e.take_commit(), "");

    // 2. Lone `z` + Shift+A commits `z` (never silently dropped) and returns false for `A`.
    assert!(!e.key(&Key::press(b'A' as u32, modifier::SHIFT)));
    assert!(!e.composing());
    assert_eq!(e.take_commit(), "z");

    // 3. Smart-quote parity reconciles on idle BackSpace and Return.
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");

    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "”");
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "”");

    assert!(!e.key(&Key::press(keysym::RETURN, 0)));
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(e.take_commit(), "“");

    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "‘");
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(e.take_commit(), "‘");

    // Popping a closing quote when its opening quote is not present in `context_before`
    // (e.g., trimmed beyond MAX_CONTEXT_BYTES) restores open parity so the next quote closes.
    let long_tail = format!("{}”", "a".repeat(1200));
    e.set_context(&long_tail, "", false);
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    assert!(e.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(
        e.take_commit(),
        "”",
        "popping closing double quote without earlier opening quote must restore closing parity"
    );

    let long_sq_tail = format!("{}’", "a".repeat(1200));
    e.set_context(&long_sq_tail, "", false);
    assert!(!e.key(&Key::press(K_BACKSPACE, 0)));
    assert!(e.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(
        e.take_commit(),
        "’",
        "popping closing single quote without earlier opening quote must restore closing parity"
    );
    e.clear();

    // 4. Mid-code 4-key edit (`khlg` + Left×2 + `x`) stays in Wubi.
    type_str(&mut *e, "khlg");
    e.key(&Key::press(keysym::LEFT, 0));
    e.key(&Key::press(keysym::LEFT, 0));
    assert!(e.key(&Key::press(b'x' as u32, 0)));
    assert_eq!(e.input(), "khlg");
    assert_eq!(e.candidates(2)[0].text, "中国");
    assert_eq!(e.preedit().text(), "khlg");
    assert_eq!(e.preedit().cursor, 2);
    e.clear();

    // 5. preedit() cursor mapping over `'` does not drift when Pinyin renders `'` as `' '`.
    type_str(&mut *e, "xi'an'yue");
    assert_eq!(e.preedit().text(), "xi an yue");
    assert_eq!(e.preedit().cursor, 0);
    let expected_offsets = [8, 7, 6, 5, 4, 3, 2, 1, 0];
    for exp in expected_offsets {
        e.key(&Key::press(keysym::LEFT, 0));
        assert_eq!(
            e.preedit().cursor,
            exp,
            "cursor drifted for xi'an'yue with shown='{}'",
            e.preedit().text()
        );
    }
    e.clear();

    // Also verify `zxi'an` where `shown` has both a synthetic `z ` prefix space and `' -> ' '`.
    type_str(&mut *e, "zxi'an");
    assert_eq!(e.preedit().text(), "z xi an");
    assert_eq!(e.preedit().cursor, 0);
    for exp in [6, 5, 4, 3, 1, 0] {
        e.key(&Key::press(keysym::LEFT, 0));
        assert_eq!(
            e.preedit().cursor,
            exp,
            "cursor drifted for zxi'an with shown='{}'",
            e.preedit().text()
        );
    }
    e.clear();

    // 6. Hybrid 2-3 char `z` wildcards (`zh`, `zzh`, `zab`, `zaf`) are not hijacked as Pinyin.
    for (pat, expected) in [
        ("zh", "工上"),
        ("zzh", "工目"),
        ("zab", "工子"),
        ("zaf", "工十"),
    ] {
        type_str(&mut *e, pat);
        let cands = e.candidates(5);
        assert!(
            cands.iter().any(|c| c.text == expected),
            "wildcard {pat} expected {expected}, got {cands:?}"
        );
        e.clear();
    }

    // 7. `z`-prefixed Pinyin fallback filters emoji consistently with `is_all_han`.
    type_str(&mut *e, "znihao");
    let znh = e.candidates(5);
    assert_eq!(
        znh.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["你好"],
        "emoji must be filtered from z-prefixed Pinyin fallback: {znh:?}"
    );
    e.clear();

    // 8. 5th key respects explicitly highlighted Pinyin fallback candidate.
    type_str(&mut *e, "wubi");
    let wb_cands = e.candidates(5);
    let py_idx = wb_cands
        .iter()
        .position(|c| c.text == "无比")
        .expect("无比 Pinyin fallback candidate");
    for _ in 0..py_idx {
        e.key(&Key::press(keysym::DOWN, 0));
    }
    assert_eq!(e.highlighted(), py_idx as i32);
    e.key(&Key::press(b'k' as u32, 0));
    assert_eq!(e.take_commit(), "无比");
    assert_eq!(e.input(), "k");
    e.clear();

    // 9. Partial S2T/T2S conversion chains into pinyin_fallback instead of short-circuiting.
    assert_eq!(e.to_traditional("国体"), "國體");
    assert_eq!(e.to_simplified("國體"), "国体");
}

#[test]
fn wave1_field_gating_dynfreq_suffix_max_my_words_dedup_and_flush_norm() {
    let dir = TempDir::new("wave1_fields_dynfreq");
    let user_dir = dir.path().join("user");
    fs::create_dir_all(&user_dir).unwrap();

    let mut b = make_standard_wubi_fixture();
    b.add("tmwy", "微信", 40000);
    b.add("tmwy", "笍", 14918);
    b.add("ntcy", "发", 45000);
    b.add("ntcy", "發", 30000);
    let dict_path = write_temp_file(dir.path(), "wb86.dict", &b.build());

    // Traditional My Word `五筆` collides with Simplified dict entry `五笔` on `ggtt`.
    fs::write(
        user_dir.join("zh_my_words.tsv"),
        "五筆\twu bi\t1000\n五笔\twu bi\t500\n",
    )
    .unwrap();

    let lm_contexts = Arc::new(Mutex::new(Vec::<String>::new()));
    let lm_contexts_c = Arc::clone(&lm_contexts);
    let mut e = make_wubi(WubiPaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        lm_score: Some(Box::new(move |ctx, texts| {
            lm_contexts_c.lock().unwrap().push(ctx.to_owned());
            vec![-5.0; texts.len()]
        })),
        ..Default::default()
    });

    // 1. Field::Number and Field::Phone never compose, leak context, or trigger LM.
    for field in [Field::Number, Field::Phone] {
        e.set_field(Field::Text);
        e.set_context("前文", "", false);
        e.set_field(field);
        e.set_context("12345", "", false);
        assert!(!e.key(&Key::press(b'k' as u32, 0)));
        assert!(!e.composing());
        assert!(e.candidates(5).is_empty());
        e.set_field(Field::Text);
        lm_contexts.lock().unwrap().clear();
        type_str(&mut *e, "khlg");
        let _ = e.candidates(3);
        assert!(
            lm_contexts.lock().unwrap().is_empty(),
            "field {field:?} must clear context and not leak into subsequent LM calls"
        );
        e.clear();
    }

    // 2. Simplified mode deduplicates Traditional My Word `五筆` against `五笔` (both dict and My Word),
    //    while keeping distinct dict entries `发`/`發` on `ntcy`.
    type_str(&mut *e, "ggtt");
    let ggtt = e.candidates(10);
    assert_eq!(
        ggtt.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["五筆", "来来往往", "开玩笑"],
        "Traditional My Word must dedup against Simplified dict/My Word entries: {ggtt:?}"
    );
    // 3. flush() normalizes Traditional My Word text via to_simplified before pushing context.
    lm_contexts.lock().unwrap().clear();
    e.flush();
    assert_eq!(e.take_commit(), "五筆");
    type_str(&mut *e, "khlg");
    let _ = e.candidates(3);
    assert!(
        lm_contexts.lock().unwrap().iter().any(|c| c == "五笔"),
        "flush() must push Simplified context, got {:?}",
        *lm_contexts.lock().unwrap()
    );
    e.clear();

    type_str(&mut *e, "ntcy");
    let ntcy = e.candidates(5);
    assert_eq!(
        ntcy.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["发", "發"],
        "distinct dict entries must stay separate in Simplified mode: {ntcy:?}"
    );
    e.clear();

    // 4. 4-key dynamic_freq suffix_max: rare static `笍` (commits=1) must NOT jump above both
    //    high-freq static `微信` (40000) and novel learned `新词二` (commits=2).
    let dyn_on = Settings {
        wubi_dynamic_freq: Some(true),
        ..Settings::default()
    };
    let learned_path = user_dir.join("wb86_learned.tsv");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    fs::write(
        &learned_path,
        format!("# SebType wb86_learned 1\ntmwy\t新词二\t2\t{now}\t0\n"),
    )
    .unwrap();
    e.reload();
    e.apply_settings(&dyn_on, true);

    // Pick rare static collision `笍` once (commits=1).
    type_str(&mut *e, "tmwy");
    let idx = e
        .candidates(5)
        .iter()
        .position(|c| c.text == "笍")
        .expect("笍 candidate");
    e.select_at(idx as i32);
    assert_eq!(e.take_commit(), "笍");

    type_str(&mut *e, "tmwy");
    let ranked = e.candidates(5);
    let order: Vec<&str> = ranked.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(
        order,
        vec!["新词二", "笍", "微信"],
        "rare static collision picked once must not jump above both 微信 and 2-commit 新词二: {order:?}"
    );
    e.clear();
}
