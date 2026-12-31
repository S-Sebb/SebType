// Chinese engine & LM fix tests running FakeRime + real `engines/sebtype-lm/chinese.sblm`.
// Apache-2.0, SebType.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sebtype_core::{
    fuzzy, keysym, Candidate, Engine, Field, Key, Keys, Lang, Preedit, RecentContext, Segment,
    Settings,
};
use sebtype_pinyin::{with_chinese_model, ChineseModelPaths, ChineseRankDump};

const LIST_WAIT: Duration = Duration::from_millis(350);
static FILE_SEQ: AtomicU64 = AtomicU64::new(0);

fn zh_model() -> String {
    if let Ok(p) = std::env::var("SEBTYPE_TEST_ZH_MODEL") {
        if !p.is_empty() {
            return p;
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../engines/sebtype-lm/chinese.sblm")
        .to_string_lossy()
        .into_owned()
}

struct FakeItem {
    text: String,
    letters: usize,
    partial: bool,
}

struct FakeRimeState {
    words: BTreeMap<String, Vec<String>>,
    full: BTreeMap<String, String>,
    spelled: BTreeMap<String, String>,
    cand_preedit: BTreeMap<String, String>,
    extra_readings: BTreeMap<char, Vec<String>>,
    input: String,
    chosen: String,
    commit: String,
    done: usize,
    alt: bool,
    picks: Vec<i32>,
    learned: Vec<String>,
    user_words: BTreeSet<String>,
    user_dict: BTreeMap<String, String>,
    taught: Vec<String>,
    fixes: BTreeMap<String, Vec<String>>,
    corrected: usize,
    keys_mode: Keys,
    sidebar: Vec<String>,
    locked_words: BTreeMap<i32, Vec<String>>,
    locked_sidebar: i32,
    fuzzy_mask: u16,
    // Optional hooks for specialized tests (RecordingRime / MixedFakeRime)
    base_ctx: String,
    plain_field: bool,
    record_ctx: bool,
    mixed_override: Option<(String, Vec<Candidate>)>,
}

impl Default for FakeRimeState {
    fn default() -> Self {
        let mut words = BTreeMap::new();
        words.insert("wo".into(), vec!["我".into(), "握".into()]);
        words.insert("ai".into(), vec!["爱".into(), "挨".into()]);
        words.insert("ni".into(), vec!["你".into(), "泥".into()]);
        words.insert("hao".into(), vec!["好".into()]);
        words.insert("nihao".into(), vec!["你好".into()]);

        let mut full = BTreeMap::new();
        full.insert("woaini".into(), "握挨泥".into());
        full.insert("nihao".into(), "你好".into());

        Self {
            words,
            full,
            spelled: BTreeMap::new(),
            cand_preedit: BTreeMap::new(),
            extra_readings: BTreeMap::new(),
            input: String::new(),
            chosen: String::new(),
            commit: String::new(),
            done: 0,
            alt: false,
            picks: Vec::new(),
            learned: Vec::new(),
            user_words: BTreeSet::new(),
            user_dict: BTreeMap::new(),
            taught: Vec::new(),
            fixes: BTreeMap::new(),
            corrected: 0,
            keys_mode: Keys::Letters,
            sidebar: Vec::new(),
            locked_words: BTreeMap::new(),
            locked_sidebar: -1,
            fuzzy_mask: 0,
            base_ctx: String::new(),
            plain_field: false,
            record_ctx: false,
            mixed_override: None,
        }
    }
}

impl FakeRimeState {
    fn to_trad_static(s: &str) -> String {
        let mut t = s.to_string();
        for (from, to) in [
            ("头发", "頭髮"),
            ("爱", "愛"),
            ("气", "氣"),
            ("头", "頭"),
            ("发", "發"),
        ] {
            t = t.replace(from, to);
        }
        t
    }

    fn to_simp_static(s: &str) -> String {
        let mut t = s.to_string();
        for (from, to) in [
            ("頭髮", "头发"),
            ("愛", "爱"),
            ("氣", "气"),
            ("頭", "头"),
            ("發", "发"),
        ] {
            t = t.replace(from, to);
        }
        t
    }

    fn shown(&self, t: &str) -> String {
        if self.alt {
            Self::to_trad_static(t)
        } else {
            t.to_string()
        }
    }

    fn list(&self) -> Vec<FakeItem> {
        let mut out = Vec::new();
        let left = &self.input[self.done..];
        if left.is_empty() {
            return out;
        }
        if let Some(u) = self.user_dict.get(left) {
            out.push(FakeItem {
                text: self.shown(u),
                letters: left.len(),
                partial: false,
            });
        }
        if let Some(f) = self.full.get(left) {
            out.push(FakeItem {
                text: self.shown(f),
                letters: left.len(),
                partial: false,
            });
        }
        for n in (1..=left.len()).rev() {
            if let Some(ws) = self.words.get(&left[..n]) {
                for t in ws {
                    out.push(FakeItem {
                        text: self.shown(t),
                        letters: n,
                        partial: n < left.len(),
                    });
                }
            }
        }
        out
    }

    fn clear(&mut self) {
        self.input.clear();
        self.chosen.clear();
        self.done = 0;
    }

    fn select_at(&mut self, i: i32) {
        let l = self.list();
        if i < 0 || (i as usize) >= l.len() {
            return;
        }
        let item = &l[i as usize];
        self.picks.push(i);
        self.chosen.push_str(&item.text);
        self.done += item.letters;
        if self.done == self.input.len() {
            self.learned.push(self.chosen.clone());
            self.commit.push_str(&self.chosen);
            self.clear();
        }
    }

    fn preedit(&self) -> Preedit {
        if self.input.is_empty() {
            return Preedit::default();
        }
        let syl = if self.done == 0 {
            if let Some(s) = self.spelled.get(&self.input) {
                s.clone()
            } else {
                self.auto_spelled()
            }
        } else {
            self.auto_spelled()
        };
        let mut p = Preedit::default();
        if !self.chosen.is_empty() {
            p.segments.push(Segment {
                text: self.chosen.clone(),
                underline: true,
                highlight: false,
            });
        }
        p.segments.push(Segment {
            text: syl,
            underline: true,
            highlight: true,
        });
        p
    }

    fn auto_spelled(&self) -> String {
        let mut syl = String::new();
        let mut i = self.done;
        while i < self.input.len() {
            let mut n = 3usize.min(self.input.len() - i);
            while n > 1 && !self.words.contains_key(&self.input[i..i + n]) {
                n -= 1;
            }
            if !syl.is_empty() {
                syl.push(' ');
            }
            syl.push_str(&self.input[i..i + n]);
            i += n;
        }
        syl
    }

    fn candidate_at(&self, i: i32) -> Option<Candidate> {
        let l = self.list();
        if i < 0 || (i as usize) >= l.len() {
            return None;
        }
        let item = &l[i as usize];
        let left = &self.input[self.done..];
        let sentence = i == 0
            && self
                .full
                .get(left)
                .map(|s| s == &item.text)
                .unwrap_or(false)
            && !self
                .words
                .get(left)
                .map(|ws| ws.iter().any(|w| w == &item.text))
                .unwrap_or(false);
        Some(Candidate {
            text: item.text.clone(),
            comment: String::new(),
            learned: i == 0 && self.user_words.contains(&item.text),
            sentence,
            partial: item.partial,
        })
    }

    fn candidates(&self, max: i32) -> Vec<Candidate> {
        if let Some((ref key, ref list)) = self.mixed_override {
            if &self.input == key {
                return list.iter().take(max.max(0) as usize).cloned().collect();
            }
        }
        let mut out = Vec::new();
        for i in 0..max {
            let Some(c) = self.candidate_at(i) else {
                break;
            };
            out.push(c);
        }
        out
    }
}

struct FakeRime(Arc<Mutex<FakeRimeState>>);

impl Engine for FakeRime {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        let mut s = self.0.lock().unwrap();
        if s.keys_mode == Keys::NineKey && (b'2' as u32..=b'9' as u32).contains(&k.sym) {
            s.input.push(k.sym as u8 as char);
            return true;
        }
        if s.keys_mode == Keys::NineKey
            && (k.sym == b'1' as u32 || k.sym == b'\'' as u32)
            && !s.input.is_empty()
        {
            s.input.push('\'');
            return true;
        }
        if (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            s.input.push(k.sym as u8 as char);
            return true;
        }
        if k.sym == keysym::BACK_SPACE && !s.input.is_empty() {
            s.input.pop();
            return true;
        }
        if k.sym == b' ' as u32 && !s.input.is_empty() {
            s.select_at(0);
            return true;
        }
        let digit = if (keysym::KP_0..=keysym::KP_9).contains(&k.sym) {
            k.sym - keysym::KP_0 + b'0' as u32
        } else {
            k.sym
        };
        if s.keys_mode != Keys::NineKey
            && digit >= b'1' as u32
            && digit < b'1' as u32 + 6
            && !s.input.is_empty()
        {
            s.select_at((digit - b'1' as u32) as i32);
            return true;
        }
        if k.sym == b',' as u32 && !s.input.is_empty() {
            s.select_at(0);
        }
        if k.sym == b',' as u32 {
            s.commit.push('，');
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.0.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.0.lock().unwrap().preedit()
    }

    fn preedit_for(&mut self, index: i32) -> Preedit {
        let s = self.0.lock().unwrap();
        let mut p = s.preedit();
        let l = s.list();
        if index >= 0 && (index as usize) < l.len() && !p.segments.is_empty() {
            if let Some(cp) = s.cand_preedit.get(&l[index as usize].text) {
                p.segments.last_mut().unwrap().text = cp.clone();
            }
        }
        p
    }

    fn input(&mut self) -> String {
        self.0.lock().unwrap().input.clone()
    }

    fn composing(&mut self) -> bool {
        !self.0.lock().unwrap().input.is_empty()
    }

    fn flush(&mut self) {
        let mut s = self.0.lock().unwrap();
        let l = s.list();
        if let Some(first) = l.first() {
            let tail = s.input[s.done + first.letters..].to_string();
            let chosen = s.chosen.clone();
            s.commit.push_str(&chosen);
            s.commit.push_str(&first.text);
            s.commit.push_str(&tail);
        } else {
            let tail = s.input[s.done..].to_string();
            let chosen = s.chosen.clone();
            s.commit.push_str(&chosen);
            s.commit.push_str(&tail);
        }
        s.clear();
    }

    fn clear(&mut self) {
        self.0.lock().unwrap().clear();
    }

    fn page_size(&mut self) -> i32 {
        6
    }

    fn candidate_at(&mut self, i: i32) -> Option<Candidate> {
        self.0.lock().unwrap().candidate_at(i)
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        self.0.lock().unwrap().candidates(max)
    }

    fn highlighted(&mut self) -> i32 {
        if self.0.lock().unwrap().input.is_empty() {
            -1
        } else {
            0
        }
    }

    fn select_at(&mut self, i: i32) {
        self.0.lock().unwrap().select_at(i);
    }

    fn latin(&mut self) -> bool {
        false
    }
    fn set_latin(&mut self, _: bool) {}
    fn alternate(&mut self) -> bool {
        self.0.lock().unwrap().alt
    }
    fn set_alternate(&mut self, on: bool) {
        self.0.lock().unwrap().alt = on;
    }
    fn set_keys(&mut self, keys: Keys, _touch: bool) {
        self.0.lock().unwrap().keys_mode = keys;
    }
    fn syllable_prefixes(&mut self) -> Vec<String> {
        self.0.lock().unwrap().sidebar.clone()
    }
    fn select_syllable_prefix(&mut self, index: i32) -> bool {
        let mut s = self.0.lock().unwrap();
        if index < 0 || (index as usize) >= s.sidebar.len() {
            return false;
        }
        s.locked_sidebar = index;
        let inp = s.input.clone();
        if let Some(ws) = s.locked_words.get(&index).cloned() {
            s.words.insert(inp, ws);
        }
        true
    }
    fn corrects(&mut self) -> bool {
        !self.0.lock().unwrap().fixes.is_empty()
    }
    fn learn(&mut self, code: &str, text: &str) {
        let mut s = self.0.lock().unwrap();
        s.taught.push(format!("{code}\t{text}"));
        s.learned.push(text.to_string());
        let letters: String = code.chars().filter(|&c| c != ' ').collect();
        s.user_dict.insert(letters, text.to_string());
        s.user_words.insert(text.to_string());
    }
    fn corrections(&mut self, letters: &str, max: i32) -> Vec<Candidate> {
        let mut s = self.0.lock().unwrap();
        s.corrected += 1;
        s.fixes
            .get(letters)
            .map(|v| {
                v.iter()
                    .take(max.max(0) as usize)
                    .map(|t| Candidate::new(t.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn fuzzy_pinyin(&self) -> u16 {
        self.0.lock().unwrap().fuzzy_mask
    }
    fn to_traditional(&self, s: &str) -> String {
        FakeRimeState::to_trad_static(s)
    }
    fn to_simplified(&self, s: &str) -> String {
        FakeRimeState::to_simp_static(s)
    }
    fn char_readings(&self, cp: char) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .extra_readings
            .get(&cp)
            .cloned()
            .unwrap_or_default()
    }
    fn set_field(&mut self, f: Field) {
        let mut s = self.0.lock().unwrap();
        if s.record_ctx {
            s.plain_field = matches!(f, Field::Password | Field::Plain);
            if s.plain_field {
                s.base_ctx.clear();
            }
        }
    }
    fn set_context(&mut self, before: &str, _after: &str, _has_selection: bool) {
        let mut s = self.0.lock().unwrap();
        if s.record_ctx && !s.plain_field {
            s.base_ctx = before.to_string();
        }
    }
}

struct Harness {
    notify: Arc<(Mutex<usize>, Condvar)>,
    rime: Arc<Mutex<FakeRimeState>>,
    zh: Option<Box<dyn Engine>>,
    model: String,
    readings_file: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let mut h = Self {
            notify: Arc::new((Mutex::new(0), Condvar::new())),
            rime: Arc::new(Mutex::new(FakeRimeState::default())),
            zh: None,
            model: zh_model(),
            readings_file: PathBuf::new(),
        };
        h.start(Duration::ZERO, |_| {}, false, |_| {});
        h
    }

    fn start<F, P>(&mut self, delay: Duration, set_up: F, pc: bool, set_paths: P)
    where
        F: FnOnce(&mut FakeRimeState),
        P: FnOnce(&mut ChineseModelPaths),
    {
        self.zh = None;
        let state = Arc::new(Mutex::new(FakeRimeState::default()));
        {
            let mut s = state.lock().unwrap();
            set_up(&mut s);
        }
        self.rime = state.clone();

        // Build readings file matching C++ ChineseTest
        let id = FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let rpath = std::env::temp_dir().join(format!(
            "sebtype_readings_rust_{}_{}.txt",
            std::process::id(),
            id
        ));
        {
            let mut content = String::from("当\tdang\n");
            let def = FakeRimeState::default();
            let cur = state.lock().unwrap();
            for words in [&def.words, &cur.words] {
                for (letters, texts) in words {
                    for t in texts {
                        if t.len() == 3 {
                            content.push_str(t);
                            content.push('\t');
                            content.push_str(letters);
                            content.push('\n');
                        }
                    }
                }
            }
            for (inp, syl) in &cur.spelled {
                if let Some(text) = cur.full.get(inp) {
                    let mut chars = text.chars();
                    for one in syl.split_whitespace() {
                        if let Some(ch) = chars.next() {
                            content.push(ch);
                            content.push('\t');
                            content.push_str(one);
                            content.push('\n');
                        }
                    }
                }
            }
            fs::write(&rpath, content).unwrap();
        }
        if !self.readings_file.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.readings_file);
        }
        self.readings_file = rpath.clone();

        let mut paths = ChineseModelPaths {
            model: self.model.clone(),
            threads: 1,
            rank_delay: delay,
            readings: rpath.to_string_lossy().into_owned(),
            next_words: !pc,
            field_text: !pc,
            ..Default::default()
        };
        set_paths(&mut paths);

        let notify = self.notify.clone();
        self.zh = Some(with_chinese_model(
            Box::new(FakeRime(state)),
            paths,
            Some(Box::new(move || {
                let (m, cv) = &*notify;
                *m.lock().unwrap() += 1;
                cv.notify_all();
            })),
        ));
    }

    fn start_fixing(&mut self, delay: Duration, pc: bool) {
        self.start(
            delay,
            |r| {
                for (k, v) in [
                    ("yue", "越"),
                    ("lai", "来"),
                    ("yu", "鱼"),
                    ("xiao", "小"),
                    ("xiang", "想"),
                    ("fang", "方"),
                ] {
                    r.words.insert(k.into(), vec![v.into()]);
                }
                r.full.insert("yuelaiyuxiao".into(), "越来鱼小".into());
                r.fixes.insert(
                    "yuelaiyuxiao".into(),
                    vec!["越来越小".into(), "越来越少".into()],
                );
                r.full.insert("xingfangshefa".into(), "行方设法".into());
                r.spelled
                    .insert("xingfangshefa".into(), "xing fang she fa".into());
                r.fixes
                    .insert("xingfangshefa".into(), vec!["想方设法".into()]);
            },
            pc,
            |_| {},
        );
    }

    fn zh(&mut self) -> &mut dyn Engine {
        self.zh.as_deref_mut().unwrap()
    }

    fn ready_count(&self) -> usize {
        *self.notify.0.lock().unwrap()
    }

    fn ready(&self, after: usize) -> bool {
        self.ready_for(after, Duration::from_secs(60))
    }

    fn ready_for(&self, after: usize, wait: Duration) -> bool {
        let (m, cv) = &*self.notify;
        let guard = m.lock().unwrap();
        let (g, _) = cv.wait_timeout_while(guard, wait, |c| *c <= after).unwrap();
        *g > after
    }

    fn type_str(&mut self, s: &str) {
        for b in s.bytes() {
            let _ = self.zh().key(&Key::press(b as u32, 0));
        }
    }

    fn type_and_wait(&mut self, s: &str) {
        let before = self.ready_count();
        self.type_str(s);
        assert!(self.ready(before), "timed out waiting for ready on {s}");
        // Wait for any subsequent queued keystroke updates to settle
        while self.zh().updating() {
            let cur = self.ready_count();
            if !self.ready_for(cur, Duration::from_secs(10)) {
                break;
            }
        }
    }

    fn list(&mut self) -> Vec<String> {
        self.zh()
            .candidates(20)
            .into_iter()
            .map(|c| c.text)
            .collect()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.zh = None;
        if !self.readings_file.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.readings_file);
        }
    }
}

// ============================================================================
// Core ChineseTest suite (FakeRime + real chinese.sblm)
// ============================================================================

#[test]
fn the_models_own_candidate_comes_first_and_teaches_rime() {
    let mut h = Harness::new();
    h.type_and_wait("woaini");
    let l = h.list();
    assert!(l.len() >= 2);
    assert_eq!(l[0], "我爱你");
    assert!(l.iter().any(|x| x == "握挨泥"));
    assert_eq!(h.zh().highlighted(), 0);
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().taught, vec!["wo ai ni\t我爱你"]);
    assert!(h.rime.lock().unwrap().picks.is_empty());
    assert!(!h.zh().composing());
}

#[test]
fn the_models_misreadings_come_after_rimes_first_pages() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert(
                "dan".into(),
                ["但", "单", "弹", "蛋", "🥚", "淡", "丹", "氮", "胆", "担"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
        },
        false,
        |_| {},
    );
    h.type_and_wait("dan");
    let l = h.list();
    let dang = l.iter().position(|x| x == "当").unwrap_or(l.len());
    for s in ["但", "单", "弹", "蛋", "淡"] {
        let pos = l.iter().position(|x| x == s).unwrap();
        assert!(pos < dang, "{s} not before 当 in {l:?}");
    }
}

#[test]
fn a_misreading_keeps_its_place_behind_a_sentence() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert(
                "dan".into(),
                ["但", "单", "弹", "蛋", "🥚", "淡", "丹", "氮", "胆", "担"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
            r.words.insert("san".into(), vec!["三".into()]);
            r.full.insert("dan".into(), "诞".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("dan");
    let l = h.list();
    let mis = l
        .iter()
        .position(|x| x == "当")
        .unwrap_or(l.len())
        .min(l.iter().position(|x| x == "三").unwrap_or(l.len()));
    let dan_pos = l.iter().position(|x| x == "淡").unwrap();
    assert!(mis < dan_pos, "{l:?}");
}

#[test]
fn the_models_candidates_that_leave_letters_out_arent_listed() {
    let mut h = Harness::new();
    let syllables =
        "lan bai liang dang pi ping zong tong mei you ban bu li fa yuan tong guo de fa ";
    for (end, clause) in [
        ("an", "蓝白两党批评总统没有颁布立法院通过的法案"),
        ("a", "蓝白两档批评总统没有颁布立法院通过的发啊"),
    ] {
        let spelled = format!("{syllables}{end}");
        let inp: String = spelled.chars().filter(|&c| c != ' ').collect();
        h.start(
            Duration::ZERO,
            |r| {
                r.full.insert(inp.clone(), clause.into());
                r.spelled.insert(inp.clone(), spelled.clone());
            },
            false,
            |_| {},
        );
        h.type_and_wait(&inp);
        let l = h.list();
        assert!(l.iter().any(|x| x == clause), "{l:?}");
        for c in &l {
            let chars = c.len() as f64 / 3.0;
            assert!((chars - 20.0).abs() <= 1.0, "{inp} {l:?}");
        }
    }
}

#[test]
fn the_models_fix_of_a_typo_in_a_long_clause_comes_first() {
    let mut h = Harness::new();
    let inp = "ganggangcanjiagongzuojiuyouchederenhaixiagnzenyang";
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("hai".into(), vec!["还".into()]);
            r.words.insert("xiang".into(), vec!["想".into()]);
            r.full
                .insert(inp.into(), "刚刚参加工作就有车的人海峡功能怎样".into());
            r.spelled.insert(
                inp.into(),
                "gang gang can jia gong zuo jiu you che de ren hai xia g n zen yang".into(),
            );
        },
        false,
        |_| {},
    );
    h.type_and_wait(inp);
    let l = h.list();
    assert_eq!(l[0], "刚刚参加工作就有车的人还想怎样", "{l:?}");
}

#[test]
fn the_models_reading_of_fuzzy_pinyin_comes_first() {
    let mut h = Harness::new();
    let inp = "zesiwodesu";
    h.start(
        Duration::ZERO,
        |r| {
            r.fuzzy_mask = fuzzy::Z_ZH | fuzzy::S_SH;
            r.words.insert("zhe".into(), vec!["这".into()]);
            r.words.insert("shi".into(), vec!["是".into()]);
            r.words.insert("shu".into(), vec!["书".into()]);
            r.full.insert(inp.into(), "则是我的速".into());
            r.spelled.insert(inp.into(), "ze si wo de su".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait(inp);
    assert_eq!(h.list()[0], "这是我的书");
}

#[test]
fn the_models_candidate_that_leaves_a_syllable_out_isnt_listed() {
    let mut h = Harness::new();
    let inp = "wodeshengdanbukuaile";
    let clause = "我的圣诞不快乐";
    h.start(
        Duration::ZERO,
        |r| {
            r.full.insert(inp.into(), clause.into());
            r.spelled
                .insert(inp.into(), "wo de sheng dan bu kuai le".into());
        },
        false,
        |_| {},
    );
    h.zh()
        .set_context("好幸福啊，我也想要卡婶的小餐点哭唧唧，", "", false);
    h.type_and_wait(inp);
    let l = h.list();
    assert!(!l.iter().any(|x| x == "我的圣诞快乐"), "{l:?}");
    assert_eq!(l[0], clause, "{l:?}");
}

#[test]
fn the_highlight_moves_within_the_models_list() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert(
                "wo".into(),
                ["我", "握", "窝", "卧", "沃"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    let l = h.list();
    assert_eq!(l[0], "我爱你");
    let rimes = l.iter().position(|x| x == "握挨泥").unwrap() as i32;
    h.zh().highlight_at(rimes);
    assert_eq!(h.list(), l);
    assert_eq!(h.zh().highlighted(), rimes);
    h.zh().flush();
    assert_eq!(h.zh().take_commit(), "握挨泥");

    h.zh().set_context("", "", false);
    h.type_and_wait("woaini");
    assert_eq!(h.list(), l);
    assert!(l.len() > 6);
    h.zh().change_page(true);
    assert_eq!(h.zh().highlighted(), 6);
    assert_eq!(h.zh().page().items[0].text, l[6]);
    assert!(l.len() < 12);
    h.zh()
        .key(&Key::press(b'1' as u32 + (l.len() - 6) as u32, 0));
    assert_eq!(h.zh().take_commit(), "");
    assert!(h.zh().composing());
    assert_eq!(h.list(), l);
    assert_eq!(h.zh().highlighted(), 6);
    h.zh().key(&Key::press(keysym::PAGE_UP, 0));
    h.zh().key(&Key::press(keysym::DOWN, 0));
    h.zh().key(&Key::press(keysym::UP, 0));
    assert_eq!(h.zh().highlighted(), 0);
    assert_eq!(h.list(), l);
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().learned.last().unwrap(), "我爱你");
}

#[test]
fn rimes_split_word_outranks_the_models_misreading() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.full.insert("jiangeshen".into(), "健个身".into());
            r.spelled.insert("jiangeshen".into(), "jian ge shen".into());
        },
        false,
        |_| {},
    );
    h.zh().set_context("我再去", "", false);
    h.type_and_wait("jiangeshen");
    assert_eq!(h.list()[0], "健个身");
}

#[test]
fn picking_rimes_candidate_selects_it_by_rimes_index() {
    let mut h = Harness::new();
    h.type_and_wait("nihao");
    let l = h.list();
    let at = l.iter().position(|x| x == "你好").unwrap() as i32;
    h.zh().select_at(at);
    assert_eq!(h.rime.lock().unwrap().picks, vec![0]);
    assert_eq!(h.zh().take_commit(), "你好");
}

#[test]
fn a_late_list_never_shows() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(300), |_| {}, false, |_| {});
    h.type_and_wait("nihao");
    h.zh().clear();
    let before = h.ready_count();
    h.type_str("wo");
    h.type_str("a");
    h.zh().clear();
    h.type_str("woaini");
    assert!(h.list().is_empty());
    assert!(h.ready(before));
    assert_eq!(h.ready_count(), before + 1);
    assert_eq!(h.list()[0], "我爱你");
}

#[test]
fn a_key_changes_the_list_once_to_the_models() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(50), |_| {}, false, |_| {});
    h.type_and_wait("woain");
    let before = h.list();
    let readies = h.ready_count();
    h.type_str("i");
    assert_eq!(h.list(), before);
    assert!(h.ready(readies));
    let shown = h.list();
    assert_eq!(shown[0], "我爱你");
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.list(), shown);
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "");
    for _ in 0..100 {
        if h.list() != shown {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let next = h.list();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.list(), next);
    assert!(!next.is_empty());
}

#[test]
fn the_self_test_sees_rimes_list_at_once() {
    let mut h = Harness::new();
    h.type_and_wait("woaini");
    let l = h.zh().try_typing("ni", 20, Field::Text);
    assert!(!l.is_empty());
    assert_eq!(l[0].text, "你");
    assert!(!h.zh().composing());
    assert_eq!(h.zh().take_commit(), "");
}

#[test]
fn a_tap_while_the_list_is_kept_picks_the_word_shown() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(50), |_| {}, false, |_| {});
    h.type_and_wait("woain");
    let shown = h.list();
    h.type_str("i");
    assert_eq!(h.list(), shown);
    let rimes = h.rime.lock().unwrap().candidates(20);
    let mut i = 0;
    while i < shown.len() && i < rimes.len() && shown[i] == rimes[i].text {
        i += 1;
    }
    assert!(i < shown.len());
    h.zh().select_at(i as i32);
    let combined = format!("{}{}", h.zh().take_commit(), h.zh().preedit().text());
    assert!(
        combined.starts_with(&shown[i]),
        "{combined} vs {}",
        shown[i]
    );
}

#[test]
fn a_key_that_picks_waits_for_the_models_list() {
    let mut h = Harness::new();
    let box_list = |h: &mut Harness, pc: bool| -> Vec<String> {
        if !pc {
            h.list()
        } else {
            h.zh().page().items.into_iter().map(|c| c.text).collect()
        }
    };
    for (sym, index, on_pc) in [
        (b' ' as u32, 0usize, false),
        (b'2' as u32, 1usize, false),
        (b' ' as u32, 0usize, true),
        (b'2' as u32, 1usize, true),
        (keysym::KP_0 + 2, 1usize, true),
    ] {
        h.start(Duration::from_millis(50), |_| {}, on_pc, |_| {});
        h.type_and_wait("woaini");
        let model = box_list(&mut h, on_pc);
        assert!(model.len() > 1);
        assert_ne!(
            model[index],
            h.rime.lock().unwrap().candidates((index + 1) as i32)[index].text
        );
        h.zh().clear();
        h.type_and_wait("woain");
        let before = box_list(&mut h, on_pc);
        h.type_str("i");
        assert_eq!(box_list(&mut h, on_pc), before);
        h.zh().key(&Key::press(sym, 0));
        let combined = format!("{}{}", h.zh().take_commit(), h.zh().preedit().text());
        assert!(
            combined.starts_with(&model[index]),
            "{combined} vs {}",
            model[index]
        );
        h.zh().clear();
    }
}

// ============================================================================
// ChineseFixTest suite
// ============================================================================

#[test]
fn fix_the_correction_is_in_the_keys_own_list() {
    let mut h = Harness::new();
    for pc in [true, false] {
        h.start_fixing(Duration::ZERO, pc);
        h.type_and_wait("xing");
        h.zh().clear();
        h.type_str("xingfangshefa");
        for _ in 0..500 {
            if !h.zh().list_coming() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!h.zh().list_coming());
        let shown = h.list();
        assert_eq!(shown[0], "想方设法", "pc={pc}");
        assert!(!h.zh().updating());
        let after = h.ready_count();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(h.ready_count(), after, "pc={pc}");
        assert_eq!(h.list(), shown, "pc={pc}");
    }
}

#[test]
fn fix_the_reported_slip_reads_as_meant() {
    let mut h = Harness::new();
    h.start_fixing(Duration::ZERO, false);
    h.type_and_wait("yuelaiyuxiao");
    assert_eq!(h.list()[0], "越来越小");
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "越来越小");
}

#[test]
fn fix_a_correction_the_model_favours_comes_first() {
    let mut h = Harness::new();
    h.start_fixing(Duration::ZERO, false);
    h.type_and_wait("xingfangshefa");
    assert!(h.rime.lock().unwrap().corrected > 0);
    let l = h.list();
    assert_eq!(l[0], "想方设法");
    assert!(l.iter().any(|x| x == "行方设法"));
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "想方设法");
    assert_eq!(
        h.rime.lock().unwrap().taught,
        vec!["xing fang she fa\t想方设法"]
    );
}

#[test]
fn fix_a_correction_with_both_confusions_in_one_syllable_stays() {
    let mut h = Harness::new();
    let inp = "wozaisengzenghuocezang";
    h.start(
        Duration::ZERO,
        |r| {
            r.fuzzy_mask = fuzzy::ALL;
            for (k, v) in [
                ("wo", "我"),
                ("zai", "在"),
                ("shen", "深"),
                ("zhen", "圳"),
                ("huo", "火"),
                ("che", "车"),
                ("zhan", "站"),
            ] {
                r.words.insert(k.into(), vec![v.into()]);
            }
            r.fixes.insert(inp.into(), vec!["我在深圳火车站".into()]);
        },
        false,
        |_| {},
    );
    h.type_and_wait(inp);
    let l = h.list();
    assert!(l.iter().any(|x| x == "我在深圳火车站"), "{l:?}");
}

#[test]
fn fix_a_correction_is_a_slip_of_neighbouring_keys() {
    let mut h = Harness::new();
    for inp in ["linyutou", "xinbuzauyam"] {
        h.start(
            Duration::ZERO,
            |r| {
                for (k, v) in [
                    ("lin", "林"),
                    ("yu", "宇"),
                    ("tao", "滔"),
                    ("xin", "心"),
                    ("bu", "不"),
                    ("zai", "在"),
                    ("yan", "焉"),
                ] {
                    r.words.insert(k.into(), vec![v.into()]);
                }
                r.full.insert("linyutou".into(), "淋浴头".into());
                r.spelled.insert("linyutou".into(), "lin yu tou".into());
                r.fixes.insert("linyutou".into(), vec!["林宇滔".into()]);
                r.full.insert("xinbuzauyam".into(), "新不早压".into());
                r.spelled
                    .insert("xinbuzauyam".into(), "xin bu zao ya m".into());
                r.fixes
                    .insert("xinbuzauyam".into(), vec!["心不在焉".into()]);
            },
            false,
            |_| {},
        );
        h.type_and_wait(inp);
        let l = h.list();
        if inp == "linyutou" {
            assert!(!l.iter().any(|x| x == "林宇滔"), "{l:?}");
        } else {
            assert_eq!(l[0], "心不在焉", "{l:?}");
        }
    }
}

#[test]
fn fix_a_correction_beats_a_plausible_literal() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            for (k, v) in [("wo", "我"), ("bu", "不"), ("xiang", "想"), ("qu", "去")] {
                r.words.insert(k.into(), vec![v.into()]);
            }
            r.full.insert("wobuxingqu".into(), "我不兴趣".into());
            r.spelled
                .insert("wobuxingqu".into(), "wo bu xing qu".into());
            r.fixes.insert("wobuxingqu".into(), vec!["我不想去".into()]);
        },
        false,
        |_| {},
    );
    h.type_and_wait("wobuxingqu");
    assert_eq!(h.list()[0], "我不想去");
}

#[test]
fn fix_a_learned_first_stays_ahead_of_a_correction() {
    let mut h = Harness::new();
    h.start_fixing(Duration::ZERO, false);
    h.rime.lock().unwrap().user_words.insert("行方设法".into());
    h.type_and_wait("xingfangshefa");
    let l = h.list();
    assert_eq!(l[0], "行方设法");
    assert_eq!(l[1], "想方设法");
}

#[test]
fn fix_updating_until_the_correction_is_weighed() {
    let mut h = Harness::new();
    h.start_fixing(Duration::from_millis(150), true);
    h.rime.lock().unwrap().words.insert(
        "xing".into(),
        ["行", "形", "型", "星", "兴", "性", "醒", "姓"]
            .into_iter()
            .map(String::from)
            .collect(),
    );
    h.type_and_wait("xing");
    h.zh().clear();
    let before = h.ready_count();
    h.type_str("xingfangshefa");
    assert!(h.zh().updating());
    assert!(h.zh().list_coming());
    assert!(h.ready(before));
    assert!(h.rime.lock().unwrap().corrected > 0);
    assert_eq!(h.zh().page().items[0].text, "想方设法");
    assert!(!h.zh().updating());
    assert!(!h.zh().list_coming());
}

#[test]
fn fix_space_before_the_correction_commits_what_is_shown() {
    let mut h = Harness::new();
    h.start_fixing(Duration::from_millis(400), false);
    h.type_and_wait("xing");
    h.zh().clear();
    h.type_str("xingfangshefa");
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "行方设法");
    std::thread::sleep(Duration::from_millis(450));
    assert!(!h.list().iter().any(|x| x == "想方设法"));
}

// ============================================================================
// Remaining ChineseTest cases (Traditional, NextWords, Wait, Context, 9-Key, Guards)
// ============================================================================

#[test]
fn traditional_and_next_words() {
    let mut h = Harness::new();
    h.zh().set_alternate(true);
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我愛你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我愛你");
    assert_eq!(h.rime.lock().unwrap().learned, vec!["我爱你"]);

    let before = h.ready_count();
    h.zh().set_context("今天天氣很", "", false);
    assert!(h.ready(before));
    let next = h.list();
    let hao_idx = next.iter().position(|x| x == "好").unwrap() as i32;
    h.zh().select_at(hao_idx);
    assert_eq!(h.zh().take_commit(), "好");
}

#[test]
fn without_next_words_a_commit_empties_the_list() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(50), |_| {}, true, |_| {});
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    let before = h.ready_count();
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert!(h.list().is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(h.ready_count(), before);
    assert!(h.list().is_empty());
}

#[test]
fn updating_until_the_models_list_comes() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(50), |_| {}, true, |_| {});
    h.type_and_wait("woaini");
    assert!(!h.zh().updating());
    assert!(!h.zh().list_coming());
    let before = h.ready_count();
    h.type_str("w");
    assert!(h.zh().updating());
    assert!(h.zh().list_coming());
    assert!(h.ready(before));
    assert!(!h.zh().updating());
    assert!(!h.zh().list_coming());
    h.zh().clear();
    assert!(!h.zh().updating());
    assert!(!h.zh().list_coming());
}

#[test]
fn a_late_models_list_is_waited_for() {
    let mut h = Harness::new();
    for pc in [true, false] {
        h.start(Duration::from_millis(60), |_| {}, pc, |_| {});
        h.type_and_wait("woain");
        let before = h.list();
        let readies = h.ready_count();
        h.type_str("i");
        assert!(h.zh().list_coming(), "pc={pc}");
        assert_eq!(h.list(), before, "pc={pc}");
        assert!(h.ready(readies));
        assert!(!h.zh().list_coming(), "pc={pc}");
        assert_eq!(h.list()[0], "我爱你", "pc={pc}");

        h.zh().clear();
        h.type_and_wait("woain");
        h.type_str("i");
        h.zh().key(&Key::press(b' ' as u32, 0));
        assert_eq!(h.zh().take_commit(), "我爱你", "pc={pc}");

        h.start(Duration::from_millis(60), |_| {}, pc, |_| {});
        h.type_and_wait("woain");
        h.type_str("i");
        h.zh().flush();
        assert_eq!(h.zh().take_commit(), "我爱你", "pc={pc}");
    }
    h.start(Duration::from_millis(60), |_| {}, true, |_| {});
    h.type_and_wait("woain");
    h.type_str("i");
    let _ = h.zh().page();
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你");
}

#[test]
fn a_list_asked_for_while_the_model_loads_is_held() {
    let mut h = Harness::new();
    h.type_str("woaini");
    assert!(h.zh().list_coming());
    let shown = h.list();
    assert!(h.zh().list_held() > Duration::ZERO);
    assert!(!shown.iter().any(|x| x == "握挨泥"));
    assert!(h.ready(0));
    assert_eq!(h.list()[0], "我爱你");

    h.model = "/nonexistent/chinese.sblm".into();
    h.start(Duration::ZERO, |_| {}, false, |_| {});
    let before = h.ready_count();
    h.type_str("woaini");
    let _ = h.list();
    assert!(h.ready_for(before, Duration::from_secs(1)));
    assert!(!h.zh().list_coming());
    assert_eq!(h.list()[0], "握挨泥");
    assert_eq!(h.zh().list_held(), Duration::ZERO);
}

#[test]
fn the_wait_ends_at_the_cap() {
    let mut h = Harness::new();
    h.start(Duration::from_millis(400), |_| {}, false, |_| {});
    h.type_and_wait("woain");
    let before = h.list();
    h.type_str("i");
    assert_eq!(h.list(), before);
    let held = h.zh().list_held();
    assert!(held > Duration::ZERO);
    assert!(held <= LIST_WAIT);
    std::thread::sleep(Duration::from_millis(100));
    h.type_str("w");
    h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    assert_eq!(h.list(), before);
    assert!(h.zh().list_held() <= held.saturating_sub(Duration::from_millis(90)));
    std::thread::sleep(LIST_WAIT - Duration::from_millis(90));
    assert_eq!(h.zh().list_held(), Duration::from_millis(1));
    assert!(h.zh().list_coming());
    assert_eq!(h.list()[0], "握挨泥");
    assert_eq!(h.zh().list_held(), Duration::ZERO);

    h.zh().clear();
    h.type_and_wait("woain");
    let typed = Instant::now();
    h.type_str("i");
    std::thread::sleep(Duration::from_millis(200));
    h.zh().key(&Key::press(b' ' as u32, 0));
    assert!(typed.elapsed() < LIST_WAIT + Duration::from_millis(100));
    assert_eq!(h.zh().take_commit(), "握挨泥");
}

#[test]
fn on_the_pcs_a_key_the_app_takes_ends_the_context() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("guo".into(), vec!["过".into(), "国".into(), "锅".into()]);
        },
        true,
        |_| {},
    );
    h.zh().set_context("中华人民共和", "", false);
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "国");
    for _ in 0..3 {
        h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    }
    assert!(!h.zh().composing());
    h.zh().key(&Key::press(0xfe03, 0)); // AltGr keeps context
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "国");
    for _ in 0..3 {
        h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    }
    // Single idle Backspace pops 1 Han char ("和"), preserving "中华人民共" -> still predicts "国"
    h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "国");
    for _ in 0..3 {
        h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    }
    // Left arrow invalidates context -> reverts to "过"
    h.zh().key(&Key::press(keysym::LEFT, 0));
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "过");
}

#[test]
fn cross_enter_recent_context_forget_and_session_cache() {
    let now = Arc::new(Mutex::new(sebtype_core::TimePoint::from_secs(3000)));
    let clk = now.clone();
    let rc = Arc::new(RecentContext::new(Arc::new(move || *clk.lock().unwrap())));

    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("guo".into(), vec!["过".into(), "国".into(), "锅".into()]);
        },
        false,
        |_| {},
    );
    h.zh().set_recent_context(Some(rc.clone()), "app.chat");
    h.zh().set_context("", "", false);
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "过");
    h.zh().clear();

    rc.record_turn("app.chat", "中华人民共和");
    h.zh().set_recent_context(None, "");
    let b1 = h.ready_count();
    h.zh().set_context("", "", false);
    assert!(h.ready(b1));
    let empty_no_rc = h.list();

    h.zh().set_recent_context(Some(rc.clone()), "app.chat");
    let b2 = h.ready_count();
    h.zh().set_context("", "", false);
    assert!(h.ready(b2));
    let empty_next = h.list();
    assert_eq!(empty_next, empty_no_rc);
    if !empty_next.is_empty() {
        assert_ne!(empty_next[0], "国");
    }

    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "国");
    h.zh().clear();

    // Non-empty live context: nextWords uses RecentContext + live text
    {
        let clk2 = now.clone();
        let rc_next = Arc::new(RecentContext::new(Arc::new(move || *clk2.lock().unwrap())));
        let turn1 = "明天去北京出差";
        let live = "我想买一张";
        rc_next.record_turn("app.chat", turn1);
        h.zh().set_recent_context(None, "");
        let b = h.ready_count();
        h.zh().set_context(live, "", false);
        assert!(h.ready(b));
        let next_no_rc = h.list();

        let b = h.ready_count();
        h.zh().set_context(&format!("{turn1}\n{live}"), "", false);
        assert!(h.ready(b));
        let next_comp = h.list();

        h.zh().set_recent_context(Some(rc_next), "app.chat");
        let b = h.ready_count();
        h.zh().set_context(live, "", false);
        assert!(h.ready(b));
        let next_with_rc = h.list();
        assert_eq!(next_with_rc, next_comp);
        assert_ne!(next_with_rc, next_no_rc);
    }

    // forget() clears live context immediately
    h.zh().set_recent_context(Some(rc.clone()), "");
    h.zh().set_context("中华人民共和", "", false);
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "国");
    h.zh().clear();
    h.zh().forget();
    h.type_and_wait("guo");
    assert_eq!(h.list()[0], "过");
    h.zh().clear();

    // SessionCache boosts & injects recently committed phrase
    rc.clear_all();
    rc.record_commit("app.chat", "星际漫游", "xing ji man you", Lang::Chinese);
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("xing".into(), vec!["星".into()]);
            r.words.insert("ji".into(), vec!["际".into()]);
            r.words.insert("man".into(), vec!["漫".into()]);
            r.words.insert("you".into(), vec!["游".into()]);
            r.words.insert(
                "xingjimanyou".into(),
                vec!["兴及慢优".into(), "行记满有".into()],
            );
            r.spelled
                .insert("xingjimanyou".into(), "xing ji man you".into());
        },
        false,
        |_| {},
    );
    h.zh().set_recent_context(Some(rc), "app.chat");
    h.type_and_wait("xingjimanyou");
    let boosted = h.list();
    assert!(boosted.iter().any(|x| x == "星际漫游"), "{boosted:?}");
}

#[test]
fn punctuation_flush_and_partial_flush() {
    let mut h = Harness::new();
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().key(&Key::press(b',' as u32, 0));
    assert_eq!(h.zh().take_commit(), "我爱你，");

    h.start(Duration::ZERO, |_| {}, false, |_| {});
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().flush();
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().learned, vec!["我爱你"]);
    assert!(!h.zh().composing());

    h.type_and_wait("nihaoo");
    assert_eq!(h.list()[0], "你好");
    h.zh().flush();
    assert_eq!(h.zh().take_commit(), "你好o");
    assert!(!h.zh().composing());
}

#[test]
fn only_a_learned_rime_first_stays_ahead() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("women".into(), vec!["沃门".into(), "我们".into()]);
            r.words.insert("men".into(), vec!["们".into()]);
            r.user_words.insert("沃门".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("women");
    let l = h.list();
    assert_eq!(l[0], "沃门");
    assert!(l.iter().any(|x| x == "我们"));

    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("women".into(), vec!["沃门".into(), "我们".into()]);
            r.words.insert("men".into(), vec!["们".into()]);
        },
        false,
        |_| {},
    );
    h.type_and_wait("women");
    let l = h.list();
    assert_eq!(l[0], "我们");
    assert!(l.iter().any(|x| x == "沃门"));

    h.start(
        Duration::ZERO,
        |r| {
            r.user_words.insert("握挨泥".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    let l = h.list();
    assert_eq!(l[0], "握挨泥");
    assert!(l.iter().any(|x| x == "我爱你"));

    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("qqzz".into(), vec!["sebword".into(), "全球最早".into()]);
            r.user_words.insert("sebword".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("qqzz");
    let l = h.list();
    assert_eq!(l[0], "sebword");
    assert!(l.iter().any(|x| x == "全球最早"));
}

#[test]
fn teaching_pieces_failed_teach_and_syllable_learning() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("woai".into(), vec!["我爱".into()]);
            r.spelled.insert("woaini".into(), "wo ai n i".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().picks.len(), 2);
    assert_eq!(h.rime.lock().unwrap().learned, vec!["我爱你"]);

    // Failed teach still commits model's text
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("ni".into(), vec!["泥".into()]);
            r.spelled.insert("woaini".into(), "wo ai n i".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().picks.len(), 2);
    assert!(h.rime.lock().unwrap().learned.is_empty());
    assert!(!h.zh().composing());

    // Pick Rime can't spell is learned under syllables (and respects learning=false)
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("ni".into(), vec!["泥".into()]);
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert_eq!(h.rime.lock().unwrap().taught, vec!["wo ai ni\t我爱你"]);
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");

    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("ni".into(), vec!["泥".into()]);
        },
        false,
        |_| {},
    );
    h.zh().apply_settings(&Settings::default(), false);
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我爱你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我爱你");
    assert!(h.rime.lock().unwrap().taught.is_empty());
}

#[test]
fn traditional_phrase_no_list_after_stop_and_password_field() {
    let mut h = Harness::new();
    h.zh().set_alternate(true);
    h.type_and_wait("toufa");
    let l = h.list();
    assert!(l.iter().any(|x| x == "頭髮"));
    assert!(!l.iter().any(|x| x == "頭發"));

    // Password field never reaches model
    h.start(Duration::ZERO, |_| {}, false, |_| {});
    h.zh().set_field(Field::Password);
    h.zh().set_context("中华人民共和", "", false);
    let before = h.ready_count();
    h.zh().set_field(Field::Text);
    assert!(h.ready(before));
    assert!(!h.list().iter().any(|x| x == "国"));
    let before = h.ready_count();
    h.zh().set_context("中华人民共和", "", false);
    assert!(h.ready(before));
    assert!(h.list().iter().any(|x| x == "国"));

    // No list comes after stop
    h.start(Duration::from_millis(300), |_| {}, false, |_| {});
    h.type_and_wait("nihao");
    let before = h.ready_count();
    h.zh().clear();
    h.type_str("woaini");
    std::thread::sleep(Duration::from_millis(100));
    h.zh = None;
    assert_eq!(h.ready_count(), before);
}

#[test]
fn rank_dump_captures_ranking_features_without_changing_output() {
    let mut h = Harness::new();
    let dan_words: Vec<String> = ["但", "单", "弹", "蛋", "淡", "丹", "氮", "胆"]
        .into_iter()
        .map(String::from)
        .collect();
    let dw1 = dan_words.clone();
    h.start(
        Duration::ZERO,
        move |r| {
            r.words.insert("dan".into(), dw1);
        },
        false,
        |_| {},
    );
    h.type_and_wait("dan");
    let baseline = h.list();

    let dumps: Arc<Mutex<Vec<ChineseRankDump>>> = Arc::new(Mutex::new(Vec::new()));
    let active = Arc::new(AtomicBool::new(false));
    let d_sink = dumps.clone();
    let a_flag = active.clone();
    h.start(
        Duration::ZERO,
        move |r| {
            r.words.insert("dan".into(), dan_words);
        },
        false,
        move |p| {
            p.synchronous = true;
            p.dump_score_count = 6;
            p.dump_active = Some(Box::new(move || a_flag.load(Ordering::SeqCst)));
            p.on_dump = Some(Arc::new(move |d| {
                d_sink.lock().unwrap().push(d.clone());
            }));
        },
    );

    h.zh().key(&Key::press(b'd' as u32, 0));
    h.zh().key(&Key::press(b'a' as u32, 0));
    assert!(dumps.lock().unwrap().is_empty());
    active.store(true, Ordering::SeqCst);
    h.zh().key(&Key::press(b'n' as u32, 0));
    active.store(false, Ordering::SeqCst);
    assert_eq!(h.list(), baseline);

    {
        let ds = dumps.lock().unwrap();
        assert_eq!(ds.len(), 1);
        let d = &ds[0];
        assert!(d.ranked);
        assert!(d.alone);
        assert!(d.word);
        assert_eq!(d.syllables, 1);
        assert_eq!(d.letters, 3);
        assert_eq!(d.score_count, 4);
        assert!(d.rime.len() >= 7);
        for r in &d.rime[..6] {
            assert!(r.whole);
            assert!(r.scored);
            assert!(r.cond < 0.0);
            assert!(r.plain < 0.0);
        }
        assert!(!d.rime[6].scored);
        assert!(!d.generated.is_empty());
        for g in &d.generated {
            assert!(g.cond < 0.0);
            assert!(g.plain < 0.0);
        }
    }

    h.zh().clear();
    h.zh().set_context("我今天", "", false);
    h.zh().key(&Key::press(b'd' as u32, 0));
    h.zh().key(&Key::press(b'a' as u32, 0));
    active.store(true, Ordering::SeqCst);
    h.zh().key(&Key::press(b'n' as u32, 0));
    active.store(false, Ordering::SeqCst);
    let ds = dumps.lock().unwrap();
    assert_eq!(ds.len(), 2);
    assert!(ds[1].ranked);
    assert!(!ds[1].alone);
}

#[test]
fn nine_key_digits_sidebar_lock_filter_and_stale_taps() {
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("58968".into(), vec!["具有".into(), "旅游".into()]);
            r.spelled.insert("58968".into(), "ju you".into());
            r.sidebar = vec!["ju".into(), "lv".into()];
        },
        false,
        |_| {},
    );
    h.zh().set_keys(Keys::NineKey, false);
    h.zh().set_context("我们今天去北京", "", false);
    h.type_and_wait("58968");
    assert_eq!(h.zh().input(), "58968");
    assert_eq!(h.list()[0], "旅游");
    h.zh().key(&Key::press(b'1' as u32, 0));
    assert!(h.zh().composing());
    assert_eq!(h.zh().input(), "58968'");
    assert_eq!(h.zh().syllable_prefixes(), vec!["ju", "lv"]);
    assert!(h.zh().select_syllable_prefix(1));
    assert_eq!(h.rime.lock().unwrap().locked_sidebar, 1);
    assert!(!h.zh().select_syllable_prefix(9));

    // Syllable lock does not hold pre-lock candidates
    h.start(
        Duration::from_millis(150),
        |r| {
            r.words
                .insert("64426".into(), vec!["你好".into(), "米高".into()]);
            r.spelled.insert("64426".into(), "ni hao".into());
            r.sidebar = vec!["ni".into(), "mi".into()];
            r.locked_words.insert(1, vec!["米高".into()]);
        },
        false,
        |_| {},
    );
    h.zh().set_keys(Keys::NineKey, false);
    h.type_and_wait("64426");
    assert_eq!(h.list()[0], "你好");
    assert!(h.zh().select_syllable_prefix(1));
    assert_eq!(h.list()[0], "米高");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "米高");

    // Whole-candidate filter uses partial flag
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("69943".into(), vec!["命中注定".into()]);
            r.words
                .insert("6994352".into(), vec!["牛逼的了".into(), "明天见了".into()]);
            r.spelled.insert("6994352".into(), "niu bi de le".into());
        },
        false,
        |_| {},
    );
    h.zh().set_keys(Keys::NineKey, false);
    h.zh().set_context("明天见了", "", false);
    h.type_and_wait("6994352");
    let cands = h.list();
    assert_ne!(cands[0], "命中注定");
    assert_ne!(cands[1], "命中注定");

    // Fresh base candidates & reject stale taps
    h.start(
        Duration::from_millis(150),
        |r| {
            r.words.insert("9".into(), vec!["在".into()]);
            r.words.insert("94".into(), vec!["西".into(), "一".into()]);
            r.words.insert("946".into(), vec!["新".into(), "音".into()]);
            r.spelled.insert("9".into(), "z".into());
            r.spelled.insert("94".into(), "xi".into());
            r.spelled.insert("946".into(), "xin".into());
            r.words.insert("64".into(), vec!["米".into(), "你".into()]);
            r.words
                .insert("64426".into(), vec!["你好".into(), "米高".into()]);
            r.spelled.insert("64".into(), "mi".into());
            r.spelled.insert("64426".into(), "ni hao".into());
            r.sidebar = vec!["ni".into(), "mi".into()];
            r.locked_words.insert(1, vec!["米高".into()]);
        },
        false,
        |_| {},
    );
    h.zh().set_keys(Keys::NineKey, false);
    h.type_and_wait("9");
    assert_eq!(h.list()[0], "在");
    h.zh().key(&Key::press(b'4' as u32, 0));
    h.zh().select_at(0);
    assert!(h.zh().take_commit().is_empty());
    assert_eq!(h.zh().input(), "94");
    assert_eq!(h.list()[0], "西");

    h.zh().clear();
    h.type_and_wait("64426");
    assert!(h.zh().select_syllable_prefix(1));
    assert_eq!(h.list()[0], "米高");
    for _ in 0..3 {
        h.zh().key(&Key::press(keysym::BACK_SPACE, 0));
    }
    assert_eq!(h.zh().input(), "64");
    h.zh().select_at(0);
    assert!(h.zh().take_commit().is_empty());
    assert_eq!(h.list()[0], "米");
}

#[test]
fn guards_preedit_tiering_sync_context_and_mixed_tail() {
    let mut h = Harness::new();

    // 1. MisreadGuardHoldsBehindSentenceWhenFullSpanWordExists
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert(
                "shen".into(),
                ["神", "身", "审"].into_iter().map(String::from).collect(),
            );
            r.words.insert(
                "ji".into(),
                ["计", "迹", "级", "技", "及"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
            r.words.insert("jing".into(), vec!["经".into()]);
            r.words.insert("sheng".into(), vec!["升".into()]);
            r.words.insert(
                "shenji".into(),
                ["审计", "神迹", "神级", "神技"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
            r.full.insert("shenji".into(), "身及".into());
            r.spelled.insert("shenji".into(), "shen ji".into());
        },
        false,
        |_| {},
    );
    h.zh().set_context("他简直是个", "", false);
    h.type_and_wait("shenji");
    let l = h.list();
    let sj_pos = l.iter().position(|x| x == "神经");
    for exact in ["审计", "神迹", "神级", "神技"] {
        let pos = l.iter().position(|x| x == exact).unwrap();
        if let Some(sp) = sj_pos {
            assert!(pos < sp, "{exact} buried behind 神经 in {l:?}");
        }
    }

    // 2. PreeditMatchesPromotedTopCandidate
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("shui".into(), vec!["水".into(), "睡".into()]);
            r.words
                .insert("xing".into(), vec!["星".into(), "性".into(), "醒".into()]);
            r.words
                .insert("shuixing".into(), vec!["水星".into(), "睡醒".into()]);
            r.full.insert("shuixing".into(), "水洗那个".into());
            r.spelled.insert("shuixing".into(), "shui xi n g".into());
            r.cand_preedit.insert("水星".into(), "shui xing".into());
            r.cand_preedit.insert("睡醒".into(), "shui xing".into());
            for (ch, s) in [
                ('水', "shui"),
                ('睡', "shui"),
                ('星', "xing"),
                ('性', "xing"),
                ('醒', "xing"),
                ('行', "xing"),
            ] {
                r.extra_readings.insert(ch, vec![s.into()]);
            }
        },
        false,
        |_| {},
    );
    h.zh().set_context("刚", "", false);
    h.type_and_wait("shuixing");
    let l = h.list();
    assert_ne!(l[0], "水洗那个");
    assert_eq!(h.zh().preedit().text(), "shui xing");

    // 3. PartialPrefixWithSameHanCountNeverTriggersWholeWordGuard
    let last_dump: Arc<Mutex<Option<ChineseRankDump>>> = Arc::new(Mutex::new(None));
    let ds = last_dump.clone();
    h.start(
        Duration::ZERO,
        |r| {
            r.words
                .insert("biao".into(), vec!["比奥".into(), "表".into()]);
            r.words.insert("le".into(), vec!["了".into()]);
            r.full.insert("biaole".into(), "表了".into());
            r.spelled.insert("biaole".into(), "biao le".into());
        },
        false,
        move |p| {
            p.on_dump = Some(Arc::new(move |d| {
                *ds.lock().unwrap() = Some(d.clone());
            }));
        },
    );
    h.zh().set_context("", "", false);
    h.type_and_wait("biaole");
    let d = last_dump.lock().unwrap().clone().unwrap();
    assert!(d.ranked);
    assert!(!d.word);
    let biao = d.rime.iter().find(|c| c.text == "比奥").unwrap();
    assert!(!biao.whole);
    assert!(!biao.scored);
    for g in &d.generated {
        assert!(!g.misread);
    }

    // 4. PreeditDoesNotMutateHeldListOrAlterPick
    h.start(Duration::ZERO, |_| {}, false, |_| {});
    h.zh().set_context("", "", false);
    h.type_and_wait("ni");
    assert_eq!(h.list()[0], "你");
    let before = h.ready_count();
    h.type_str("hao");
    assert!(h.ready(before));
    assert_eq!(h.zh().preedit().text(), "ni hao");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "");
    assert!(h.zh().composing());

    // 5. WrongLengthIdiomDoesNotBeatExactThreeSyllablePhrase
    h.start(
        Duration::ZERO,
        |r| {
            r.words.insert("zou".into(), vec!["走".into()]);
            r.words.insert("lai".into(), vec!["来".into()]);
            r.words.insert("zhe".into(), vec!["这".into(), "着".into()]);
            r.words.insert("qu".into(), vec!["去".into()]);
            r.full.insert("zoulaizhe".into(), "走来这".into());
            r.spelled.insert("zoulaizhe".into(), "zou lai zhe".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("zoulaizhe");
    let l = h.list();
    assert!(!l.iter().any(|x| x == "走来走去"));
    assert!(l[0] == "走来这" || l[0] == "走来着");

    // 6. DeviceTieredScoreCountWidensToSixOnPcOnly
    let run_dump = |next_words: bool, threads: usize, override_sc: i32| -> i32 {
        let out = Arc::new(Mutex::new(None));
        let o = out.clone();
        let state = Arc::new(Mutex::new(FakeRimeState::default()));
        state.lock().unwrap().words.insert(
            "shi".into(),
            ["是", "事", "时", "市", "世", "史", "使"]
                .into_iter()
                .map(String::from)
                .collect(),
        );
        let p = ChineseModelPaths {
            model: zh_model(),
            threads,
            synchronous: true,
            next_words,
            field_text: next_words,
            score_count: override_sc,
            on_dump: Some(Arc::new(move |d| {
                *o.lock().unwrap() = Some(d.score_count);
            })),
            ..Default::default()
        };
        let mut eng = with_chinese_model(Box::new(FakeRime(state)), p, None);
        for b in b"shi" {
            eng.key(&Key::press(*b as u32, 0));
        }
        let val = out.lock().unwrap().unwrap();
        val
    };
    assert_eq!(run_dump(false, 4, 0), 6);
    assert_eq!(run_dump(false, 2, 0), 6);
    assert_eq!(run_dump(true, 4, 0), 4);
    assert_eq!(run_dump(false, 4, 3), 3);

    // 7. SyncBaseContextRestoresAfterPlainFieldTransition
    {
        let state = Arc::new(Mutex::new(FakeRimeState::default()));
        state.lock().unwrap().record_ctx = true;
        let p = ChineseModelPaths {
            model: zh_model(),
            threads: 2,
            synchronous: true,
            ..Default::default()
        };
        let mut eng = with_chinese_model(Box::new(FakeRime(state.clone())), p, None);
        eng.set_context("讲", "", false);
        assert_eq!(state.lock().unwrap().base_ctx, "讲");
        eng.set_field(Field::Plain);
        assert!(state.lock().unwrap().base_ctx.is_empty());
        eng.set_field(Field::Text);
        assert_eq!(state.lock().unwrap().base_ctx, "讲");
    }

    // 8. ContextWidensShortHomophonePoolAndPromotesRankFiveSix
    {
        let run_case = |ctx: &str| -> (ChineseRankDump, Vec<String>) {
            let dump = Arc::new(Mutex::new(None));
            let d = dump.clone();
            let state = Arc::new(Mutex::new(FakeRimeState::default()));
            {
                let mut s = state.lock().unwrap();
                s.words.insert(
                    "shili".into(),
                    ["实力", "势力", "失利", "视力", "示例", "实例"]
                        .into_iter()
                        .map(String::from)
                        .collect(),
                );
                s.spelled.insert("shili".into(), "shi li".into());
            }
            let p = ChineseModelPaths {
                model: zh_model(),
                threads: 2,
                synchronous: true,
                next_words: true,
                field_text: true,
                beam: -1,
                on_dump: Some(Arc::new(move |x| {
                    *d.lock().unwrap() = Some(x.clone());
                })),
                ..Default::default()
            };
            let mut eng = with_chinese_model(Box::new(FakeRime(state)), p, None);
            if !ctx.is_empty() {
                eng.set_context(ctx, "", false);
            }
            for b in b"shili" {
                eng.key(&Key::press(*b as u32, 0));
            }
            let cands = eng.candidates(6).into_iter().map(|c| c.text).collect();
            let got = dump.lock().unwrap().clone().unwrap();
            (got, cands)
        };
        let (alone_d, alone_c) = run_case("");
        assert_eq!(alone_d.score_count, 4);
        assert!(!alone_d.rime[4].scored);
        assert_eq!(alone_c[0], "实力");

        let (ctx_d, ctx_c) = run_case("写技术文档的时候最好附上几个可运行的");
        assert_eq!(ctx_d.score_count, 8);
        assert!(ctx_d.rime[4].scored);
        assert_eq!(ctx_c[0], "示例", "{ctx_c:?}");
    }

    // 9. MixedListExtraTailPreservesPrefixOrderAndDeepReachability
    {
        let run_mixed = |ctx: &str, items: Vec<Candidate>| -> Vec<String> {
            let state = Arc::new(Mutex::new(FakeRimeState::default()));
            {
                let mut s = state.lock().unwrap();
                s.spelled.insert("shili".into(), "shi li".into());
                s.mixed_override = Some(("shili".into(), items));
            }
            let p = ChineseModelPaths {
                model: zh_model(),
                threads: 2,
                synchronous: true,
                next_words: true,
                field_text: true,
                beam: -1,
                ..Default::default()
            };
            let mut eng = with_chinese_model(Box::new(FakeRime(state)), p, None);
            eng.set_context(ctx, "", false);
            for b in b"shili" {
                eng.key(&Key::press(*b as u32, 0));
            }
            eng.candidates(20).into_iter().map(|c| c.text).collect()
        };
        let mk = |t: &str, partial: bool| Candidate {
            text: t.into(),
            comment: String::new(),
            learned: false,
            sentence: false,
            partial,
        };
        let base_items = || {
            vec![
                mk("实力", false),
                mk("💪", false),
                mk("势力", false),
                mk("失利", false),
                mk("视力", false),
                mk("是", true),
                mk("时", true),
                mk("实例", false),
                mk("使", true),
                mk("示例", false),
            ]
        };
        let pos_of = |v: &[String], t: &str| v.iter().position(|x| x == t).unwrap();

        let neutral = run_mixed("这支球队的综合竞技", base_items());
        assert_eq!(neutral[0], "实力");
        assert!(pos_of(&neutral, "是") < pos_of(&neutral, "实例"));
        assert!(pos_of(&neutral, "是") < pos_of(&neutral, "示例"));

        let strong = run_mixed("写技术文档的时候最好附上几个可运行的", base_items());
        assert_eq!(strong[0], "示例");

        let emoji_items = vec![
            mk("实力", false),
            mk("💪", false),
            mk("势力", false),
            mk("失利", false),
            mk("🔥", false),
            mk("视力", false),
            mk("是", true),
            mk("时", true),
            mk("使", true),
            mk("世", true),
            mk("石砾", false),
        ];
        let out = run_mixed("我觉得这个", emoji_items);
        assert!(pos_of(&out, "视力") < pos_of(&out, "是"));
        assert!(pos_of(&out, "是") < pos_of(&out, "石砾"));
    }
}

#[test]
fn traditional_teach_picks_first_longest_duplicate_and_next_words_highlight_zero() {
    // 1. In Traditional mode, when two base candidates render to identical display text
    //    (e.g. Simplified "我爱" and Traditional "我愛" both shown as "我愛"), piece-by-piece
    //    `teach` must select the FIRST longest match (index 1, after full[0]), not the last tie.
    let mut h = Harness::new();
    h.start(
        Duration::ZERO,
        |r| {
            r.alt = true;
            r.words
                .insert("woai".into(), vec!["我爱".into(), "我愛".into()]);
            r.spelled.insert("woaini".into(), "wo ai n i".into());
        },
        false,
        |_| {},
    );
    h.type_and_wait("woaini");
    assert_eq!(h.list()[0], "我愛你");
    h.zh().select_at(0);
    assert_eq!(h.zh().take_commit(), "我愛你");
    let picks = h.rime.lock().unwrap().picks.clone();
    assert_eq!(
        picks,
        vec![1, 0],
        "teach must pick first duplicate '我愛' at index 1 (not index 2), then '你' at index 0"
    );

    // 2. When idle with next-word suggestions (base highlighted() == -1 and model items have
    //    rime == None), Chinese::highlighted() returns 0 (matching -1 on the first model item).
    h.zh().set_context("你好", "", false);
    for _ in 0..500 {
        if !h.zh().updating() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let next = h.list();
    assert!(!next.is_empty(), "expected next-word suggestions");
    assert!(!h.zh().composing());
    assert_eq!(h.zh().highlighted(), 0);
}

#[test]
fn sync_base_context_composes_recent_and_short_live_only_in_text_field() {
    let now = Arc::new(Mutex::new(sebtype_core::TimePoint::from_secs(4000)));
    let clk = now.clone();
    let rc = Arc::new(RecentContext::new(Arc::new(move || *clk.lock().unwrap())));
    rc.record_turn(
        "app.chat",
        "明天去北京出差参加重要会议讨论下季度项目进度与预算计划",
    );

    let state = Arc::new(Mutex::new(FakeRimeState::default()));
    state.lock().unwrap().record_ctx = true;
    let p = ChineseModelPaths {
        model: zh_model(),
        threads: 2,
        synchronous: true,
        ..Default::default()
    };
    let mut eng = with_chinese_model(Box::new(FakeRime(state.clone())), p, None);
    eng.set_field(Field::Text);
    eng.set_recent_context(Some(rc.clone()), "app.chat");

    // Field::Text with short live context composes RecentContext + live text, capped to 64 bytes.
    eng.set_context("我", "", false);
    let rec = rc.recent_text("app.chat", 64);
    let expected = RecentContext::utf8_tail(&RecentContext::compose_context(&rec, "我", 64), 64);
    assert!(!expected.is_empty());
    assert!(expected.len() <= 64);
    assert!(
        expected.contains('\n') && expected.ends_with("我"),
        "expected composed context ending with live text, got {expected:?}"
    );
    assert_eq!(state.lock().unwrap().base_ctx, expected);

    // Non-Text, non-Password fields (e.g. Field::Number) keep only live context and do not leak RecentContext.
    eng.set_field(Field::Number);
    eng.set_context("我", "", false);
    assert_eq!(state.lock().unwrap().base_ctx, "我");

    // Field::Plain clears base context in FakeRime and does not leak RecentContext.
    eng.set_field(Field::Plain);
    eng.set_context("我", "", false);
    assert!(state.lock().unwrap().base_ctx.is_empty());

    // Returning to Field::Text from Field::Plain restores the composed RecentContext + live context.
    eng.set_field(Field::Text);
    assert_eq!(state.lock().unwrap().base_ctx, expected);

    // Field::Password clears live context and leaks neither RecentContext nor live context.
    eng.set_field(Field::Password);
    eng.set_context("我", "", false);
    assert!(state.lock().unwrap().base_ctx.is_empty());
}
