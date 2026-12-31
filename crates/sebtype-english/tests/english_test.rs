// SebType English engine integration & unit tests: decoder, model, decision, 4-byte APK subfile
// offset, store corruption/skew-guard/I/O-error preservation, trim(), and Send-bound tests.
// Apache-2.0, SebType.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sebtype_core::{
    char_sym, default_clock, keysym, modifier, Core, Engine, Field, Key, Keys, Lang, PersonalWord,
    RecentContext, Settings, TimePoint,
};
use sebtype_english::{
    make_english, normalized_score, suggest_en_dict, CandidateKind, EnDict, EnHistoryStore,
    EnglishEngine, EnglishPaths, NgramContext, ProximityMap, SCORE_SCALE,
};
use sebtype_lm::{
    decide as lm_decide, rank as lm_rank, ranked_words as lm_ranked_words,
    Candidate as LmCandidate, EnglishLm, SCORED_CANDIDATES, SCORED_CANDIDATES_WITH_CONTEXT,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn en_dict_path() -> String {
    repo_root()
        .join("data/en-dict/en_US.dict")
        .to_string_lossy()
        .into_owned()
}

fn en_model_path() -> String {
    repo_root()
        .join("engines/sebtype-lm/english.sblm")
        .to_string_lossy()
        .into_owned()
}

fn en_legacy_history_path() -> PathBuf {
    repo_root().join("crates/sebtype-english/tests/data/UserHistoryDictionary.en_US.dict")
}

/// Serializes real-LM tests so 4-core CI runners never starve timing-sensitive LM hold/wait assertions.
fn lock_lm() -> MutexGuard<'static, ()> {
    static LM_LOCK: Mutex<()> = Mutex::new(());
    LM_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sebtype-en-rs-test-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn str_path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let dest = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).expect("copy file");
        }
    }
}

struct ReadyLatch {
    count: Mutex<usize>,
    cv: Condvar,
}

impl ReadyLatch {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            count: Mutex::new(0),
            cv: Condvar::new(),
        })
    }

    fn bump(&self) {
        let mut g = self.count.lock().unwrap_or_else(|e| e.into_inner());
        *g += 1;
        self.cv.notify_all();
    }

    fn count(&self) -> usize {
        *self.count.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_after(&self, after: usize) -> bool {
        let g = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = self
            .cv
            .wait_timeout_while(g, Duration::from_secs(60), |c| *c <= after)
            .unwrap_or_else(|e| e.into_inner());
        *g > after
    }
}

struct EnglishFixture {
    dir: TempDir,
    latch: Arc<ReadyLatch>,
    en: Option<Box<dyn Engine>>,
}

impl EnglishFixture {
    fn new(name: &str, with_model: bool) -> Self {
        let dir = TempDir::new(name);
        let latch = ReadyLatch::new();
        let mut f = Self {
            dir,
            latch,
            en: None,
        };
        if with_model {
            f.start(en_model_path(), Duration::ZERO);
        } else {
            f.start(String::new(), Duration::ZERO);
        }
        f
    }

    fn reset_user_dir(&mut self) {
        self.en = None;
        let _ = fs::remove_dir_all(self.dir.path());
        fs::create_dir_all(self.dir.path()).expect("recreate user dir");
    }

    fn start(&mut self, model: String, rank_delay: Duration) {
        self.en = None;
        let latch = Arc::clone(&self.latch);
        let paths = EnglishPaths {
            dictionary: en_dict_path(),
            dictionary_offset: 0,
            dictionary_length: 0,
            model,
            user_dir: self.dir.str_path(),
            rank_delay,
            model_offset: 0,
            model_length: 0,
            threads: 0,
        };
        self.en = Some(make_english(paths, Some(Arc::new(move || latch.bump()))));
    }

    fn en(&mut self) -> &mut dyn Engine {
        self.en.as_mut().expect("engine started").as_mut()
    }

    fn take_engine(&mut self) -> Box<dyn Engine> {
        self.en.take().expect("engine started")
    }

    fn ready(&self, after: usize) -> bool {
        self.latch.wait_after(after)
    }

    fn ready_count(&self) -> usize {
        self.latch.count()
    }

    fn type_str(&mut self, s: &str) -> bool {
        let mut taken = true;
        for ch in s.chars() {
            taken &= self.en().key(&Key::press(char_sym(ch), 0));
            self.en().settle();
        }
        taken
    }

    fn type_keys_no_settle(&mut self, s: &str) {
        for ch in s.chars() {
            self.en().key(&Key::press(char_sym(ch), 0));
        }
    }

    fn list(&mut self) -> Vec<String> {
        self.en()
            .candidates(20)
            .into_iter()
            .map(|c| c.text)
            .collect()
    }

    fn index_of(&mut self, word: &str) -> Option<usize> {
        self.list().iter().position(|w| w == word)
    }

    fn lists(&mut self, word: &str) -> bool {
        self.index_of(word).is_some()
    }

    fn load_model(&mut self) {
        let before = self.ready_count();
        self.type_str("a");
        self.en().key(&Key::press(keysym::BACK_SPACE, 0));
        assert!(self.ready(before), "model failed to load");
    }
}

#[test]
fn space_corrects_typos_and_keeps_words() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("space_corrects", false);
    f.type_str("teh ");
    assert_eq!(f.en().take_commit(), "the ");
    f.type_str("their ");
    assert_eq!(f.en().take_commit(), "their ");

    f.start(en_model_path(), Duration::ZERO);
    f.load_model();
    let readies = f.ready_count();
    f.type_str("Becuase");
    assert!(f.ready(readies));
    let l = f.list();
    assert_eq!(l[0], "Because");
    assert_eq!(l[1], "Becuase");
    assert_eq!(f.en().highlighted(), 0);
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "Because ");
    f.type_str("is ");
    assert_eq!(f.en().take_commit(), "is ");

    f.en().set_context("open file.", "", false);
    f.type_str("pu ");
    assert_eq!(f.en().take_commit(), "pu ");
}

#[test]
fn a_learned_word_typed_again_stays_with_the_model() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("learned_stays", true);
    f.load_model();

    let word = |f: &mut EnglishFixture, typed: &str, ctx: &str| {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {typed:?}");
    };
    let again = |f: &mut EnglishFixture, typed: &str, ctx: &str| -> String {
        word(f, typed, ctx);
        f.type_str(" ");
        f.en().take_commit()
    };

    for learned in ["theyre", "dont", "wontt"] {
        word(&mut f, learned, "so ");
        let idx = f.index_of(learned).expect("typed word in list");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), format!("{learned} "));
        assert_eq!(again(&mut f, learned, "so "), format!("{learned} "));
    }

    assert_eq!(again(&mut f, "Theyre", ""), "Theyre ");
    assert_eq!(again(&mut f, "THEYRE", "so "), "THEYRE ");

    for learned in ["SebType", "Cant", "Lets"] {
        word(&mut f, learned, "I met ");
        let idx = f.index_of(learned).expect("typed word in list");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), format!("{learned} "));
        assert_eq!(again(&mut f, learned, "I met "), format!("{learned} "));
    }

    assert_eq!(again(&mut f, "sebtype", "using "), "SebType ");
    assert_eq!(again(&mut f, "SEBTYPE", "using "), "SEBTYPE ");
    assert_eq!(again(&mut f, "tge", "see x."), "tge ");
    assert_eq!(again(&mut f, "tge", "I saw "), "the ");

    for learned in ["DeShawn", "iPhone"] {
        word(&mut f, learned, "I met ");
        let idx = f.index_of(learned).expect("typed word in list");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), format!("{learned} "));
        assert_eq!(again(&mut f, learned, "I met "), format!("{learned} "));
    }
    assert_eq!(again(&mut f, "Iphone", ""), "iPhone ");

    for ctx in ["", "Zorbleq "] {
        let w = if ctx.is_empty() { "Zorbleq" } else { "zorbleq" };
        word(&mut f, w, ctx);
        let idx = f.index_of(w).expect("zorbleq in list");
        f.en().select_at(idx as i32);
        f.en().take_commit();
    }
    word(&mut f, "Zorbl", "");
    let idx = f.index_of("Zorbleq");
    assert!(
        idx.is_some_and(|i| i < 3),
        "expected Zorbleq in top 3, got {:?}",
        f.list()
    );
    assert_eq!(again(&mut f, "Zorbl", ""), "Zorbl ");

    word(&mut f, "Zorbk", "");
    assert!(
        !f.index_of("Zorbleq").is_some_and(|i| i < 3),
        "unexpected Zorbleq in top 3 for typo Zorbk: {:?}",
        f.list()
    );

    word(&mut f, "ZORPS", "so ");
    let idx = f.index_of("ZORPS").expect("ZORPS in list");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "ZORPS ");
    assert_ne!(again(&mut f, "zorps", "so "), "ZORPS ");
}

#[test]
fn a_contraction_typed_without_its_apostrophe_in_context() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("contractions", true);
    f.load_model();

    let cases: &[(&str, &str, &str)] = &[
        ("I ", "couldve", "could've "),
        ("I hope ", "thatll", "that'll "),
        ("I think ", "thatd", "that'd "),
        ("I think ", "lets", "let's "),
        ("So ", "whens", "when's "),
        ("I ", "cant", "can't "),
        ("I despise such ", "cant", "can't "),
        ("Full of pious ", "cant", "can't "),
        ("as is his ", "wont", "wont "),
        ("I said ", "shant", "shan't "),
        ("I think ", "neednt", "needn't "),
        ("I said ", "oclock", "o'clock "),
        ("Thanks ", "alot", "a lot "),
        ("", "Were", "Were "),
        ("Hello. ", "Were", "Were "),
        ("I FEEL ", "ILL", "ILL "),
        ("I DESPISE SUCH ", "CANT", "CAN'T "),
        ("AS IS HIS ", "WONT", "WONT "),
        ("I ", "CANT", "CAN'T "),
        ("", "Couldve", "Could've "),
        ("Please ", "dont", "don't "),
        ("so ", "Dont", "Don't "),
        ("What ", "eas", "was "),
        ("", "towords", "towards "),
        ("on ", "ios", "iOS "),
        ("with ", "john", "John "),
        ("The ", "Id", "ID "),
        ("I feel ", "iLl", "ill "),
        ("I feel ", "IlL", "Ill "),
        ("Sure, ", "hell", "hell "),
        ("", "DeShawn", "DeShawn "),
        ("with ", "LeBron", "LeBron "),
        ("on ", "iCloud", "iCloud "),
        ("I use ", "ChatGPT", "ChatGPT "),
        ("Freud wrote about the ego and the ", "id", "id "),
        ("Show your ", "id", "ID "),
        ("Enter your ", "id", "ID "),
        ("Enter your user ", "id", "ID "),
        ("Bring your photo ", "id", "ID "),
        ("If I were you ", "id", "I'd "),
        ("Pretend you ", "ste", "are "),
        ("At ", "wor", "work "),
        ("", "Wat", "What "),
        ("", "camelCase", "camelCase "),
        ("", "userId", "userId "),
        ("the ", "turkey", "turkey "),
        ("it's ", "ok", "ok "),
        ("with ", "mom", "mom "),
        ("the ", "march", "march "),
        ("lol ", "btw", "btw "),
        ("", "btw", "btw "),
        ("", "fyi", "fyi "),
        ("my ", "fiance", "fiance "),
        ("static ", "bool", "book "),
        ("", "ssh", "ssh "),
        ("", "impl", "impl "),
        ("what's ", "ur", "ur "),
        ("", "txt", "txt "),
        ("I saw ", "hm", "him "),
        ("I ", "hm", "hm "),
        ("that's ", "goos", "good "),
        ("You are ", "goos", "good "),
        ("", "neer", "neer "),
        ("", "proffession", "profession "),
        ("Why ", "wer", "we're "),
        ("", "yeras", "years "),
        ("anabolic ", "steriods", "steroids "),
        ("", "ID", "ID "),
        ("", "ILL", "ILL "),
    ];

    for &(context, typed, committed) in cases {
        f.en().set_context(context, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {context}{typed}");
        let shown = f.list();
        f.type_str(" ");
        assert_eq!(
            f.en().take_commit(),
            committed,
            "context={context:?} typed={typed:?} shown={shown:?}"
        );
    }
}

#[test]
fn a_curly_apostrophe_is_read_as_asciis_and_kept() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("curly_apos", true);
    f.load_model();

    let curly = |s: &str| s.replace('\'', "’");
    let typing = |f: &mut EnglishFixture, context: &str, typed: &str| {
        f.en().set_context(context, "", false);
        for ch in typed.chars() {
            f.en().key(&Key::press(char_sym(ch), 0));
        }
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked));
        let shown = f.list();
        let preedit = f.en().preedit().text();
        f.type_str(" ");
        (shown, preedit, f.en().take_commit())
    };

    for (context, typed) in [
        ("I ", "don't"),
        ("", "I've"),
        ("I think ", "it's"),
        ("I ", "dpn't"),
    ] {
        let (ascii, _ascii_preedit, ascii_commit) = typing(&mut f, context, typed);
        let ctyped = curly(typed);
        let (shown, preedit, commit) = typing(&mut f, context, &ctyped);
        let expected: Vec<String> = ascii.iter().map(|w| curly(w)).collect();
        assert_eq!(shown, expected, "{context}{typed}");
        assert_eq!(preedit, ctyped);
        assert_eq!(commit, curly(&ascii_commit), "{context}{typed}");
    }

    assert_eq!(
        typing(&mut f, "I don’t think ", "it’s"),
        typing(&mut f, "I don't think ", "it’s")
    );

    let reopened = |f: &mut EnglishFixture, context: &str| {
        let ranked = f.ready_count();
        f.en().set_context(context, "", false);
        assert!(f.ready(ranked));
        let shown = f.list();
        f.type_str(" ");
        let _ = f.en().take_edit();
        (shown, f.en().take_commit())
    };
    let (ascii_shown, ascii_commit) = reopened(&mut f, "I don't");
    let (curly_shown, curly_commit) = reopened(&mut f, "I don’t");
    let curlied: Vec<String> = ascii_shown.iter().map(|w| curly(w)).collect();
    assert_eq!(curly_shown, curlied);
    assert_eq!(curly_commit, "don’t ");
    assert_eq!(curly_commit, curly(&ascii_commit));

    let mut s = Settings {
        english_words: vec![
            PersonalWord {
                word: "rock’n’roll".into(),
                frequency: 250,
                shortcut: String::new(),
            },
            PersonalWord {
                word: "dpn’t".into(),
                frequency: 250,
                shortcut: String::new(),
            },
            PersonalWord {
                word: "I'm testing this".into(),
                frequency: 250,
                shortcut: "im’t".into(),
            },
        ],
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);
    for (context, typed, offered) in [
        ("I like ", "rock'n'ro", "rock’n’roll"),
        ("I like ", "rock’n’ro", "rock’n’roll"),
        ("so ", "im’t", "I'm testing this"),
    ] {
        let (shown, _, _) = typing(&mut f, context, typed);
        assert!(shown.iter().any(|w| w == offered), "{typed} {shown:?}");
    }
    assert_eq!(typing(&mut f, "I ", "dpn’t").2, "dpn’t ");
    s.autocorrect = false;
    f.en().apply_settings(&s, true);
    assert_eq!(typing(&mut f, "so ", "y'all’d").2, "y'all’d ");

    s.autocorrect = true;
    s.english_words = vec![
        PersonalWord {
            word: "rock'n'roll".into(),
            frequency: 250,
            shortcut: "rnr".into(),
        },
        PersonalWord {
            word: "rock’n’roll".into(),
            frequency: 250,
            shortcut: "rnrc".into(),
        },
    ];
    f.en().apply_settings(&s, true);
    for (typed, offered, other) in [
        ("rnr", "rock'n'roll", "rock’n’roll"),
        ("rnrc", "rock’n’roll", "rock'n'roll"),
    ] {
        let (shown, _, _) = typing(&mut f, "I like ", typed);
        assert!(shown.iter().any(|w| w == offered), "{typed} {shown:?}");
        assert!(!shown.iter().any(|w| w == other), "{typed} {shown:?}");
    }

    s.english_words = vec![PersonalWord {
        word: "don’t".into(),
        frequency: 250,
        shortcut: String::new(),
    }];
    f.en().apply_settings(&s, true);
    s.english_words.clear();
    f.en().apply_settings(&s, true);
    assert_eq!(typing(&mut f, "Please ", "dont").2, "don't ");
}

#[test]
fn a_space_before_the_models_ranking_waits_for_it() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("space_waits", false);
    f.type_str("waht ");
    assert_eq!(f.en().take_commit(), "want ");

    f.start(en_model_path(), Duration::ZERO);
    f.en().set_context("so ", "", false);
    f.load_model();
    f.type_str("waht ");
    assert_eq!(f.en().take_commit(), "what ");
}

#[test]
fn a_key_changes_the_list_once_to_the_models_ranking() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("key_changes_once", false);
    f.start(en_model_path(), Duration::from_millis(50));
    f.en().set_context("so ", "", false);
    f.load_model();
    let readies = f.ready_count();
    f.type_str("wah");
    assert!(f.ready(readies));
    let before = f.list();
    f.en().key(&Key::press(b't' as u32, 0));
    assert_eq!(f.list(), before);
    f.en().settle();
    assert_eq!(f.list(), before);
    for _ in 0..100 {
        if f.list() != before {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.list()[0], "what");

    let shown = f.list();
    f.en().key(&Key::press(b's' as u32, 0));
    f.en().settle();
    assert_eq!(f.list(), shown);
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "what ");

    f.type_str("is");
    for _ in 0..100 {
        if f.lists("is") {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let word = f.list();
    assert!(f.lists("is"));
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "is ");
    assert_eq!(f.list(), word);
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "");
    for _ in 0..100 {
        if f.list() != word {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let next = f.list();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(f.list(), next);

    f.type_str("ok");
    for _ in 0..100 {
        if f.lists("ok") {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let ok = f.list();
    assert!(f.lists("ok"));
    f.type_str(".");
    assert_eq!(f.en().take_commit(), "ok.");
    assert_ne!(f.list(), ok);
}

#[test]
fn a_tap_picks_the_word_shown_not_a_later_ranking() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("tap_picks_shown", false);
    f.start(en_model_path(), Duration::from_millis(300));
    f.load_model();
    let mut readies = f.ready_count();
    f.type_str("waht");
    assert!(f.ready(readies));
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    f.type_str("t");
    let shown = f.list();
    assert_eq!(shown[0], "want");
    readies = f.ready_count();
    assert!(f.ready(readies));
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "want ");
}

#[test]
fn a_space_doesnt_wait_for_rankings_known_to_be_slow() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("space_slow_skip", false);
    f.start(en_model_path(), Duration::from_millis(1000));
    f.load_model();
    let readies = f.ready_count();
    f.type_str("waht");
    assert!(f.ready(readies));
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    f.type_str("t");
    let start = Instant::now();
    f.type_str(" ");
    assert!(start.elapsed() < Duration::from_millis(200));
    assert_eq!(f.en().take_commit(), "want ");
}

#[test]
fn next_words_come_from_the_worker_once_a_letter_loads_the_model() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("next_words", true);
    f.en().set_context("Thank you very ", "", false);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(f.ready_count(), 0);
    f.type_str("m");
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    assert!(f.ready(0));
    assert!(f.lists("much"), "{:?}", f.list());

    let readies = f.ready_count();
    f.en()
        .set_context("Thank you very much. See you ", "", false);
    assert!(f.ready(readies));
    assert!(!f.lists("much"));

    let before = f.ready_count();
    f.en().set_context("Thank you thank ", "", false);
    assert!(f.ready(before));
    assert!(!f.lists("youin"), "{:?}", f.list());

    let shouted = f.ready_count();
    f.en().set_context("I KNOW. ", "", false);
    assert!(f.ready(shouted));
    assert!(f.lists("I'M"), "{:?}", f.list());
}

#[test]
fn a_word_longer_than_the_dictionarys_stays_as_typed() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("long_word", true);
    f.load_model();
    f.en().set_context("so ", "", false);
    let word: String = "a".repeat(1100);
    f.type_str(&format!("{word} "));
    assert_eq!(f.en().take_commit(), format!("{word} "));
}

#[test]
fn model_a_words_score_ends_it_so_it_loses_to_the_longer_word_it_starts() {
    let _g = lock_lm();
    let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open english.sblm");
    let lp = model
        .score(
            "I",
            "dont",
            &["don".into(), "don't".into()],
            false,
            None,
            false,
            None,
            None,
        )
        .expect("score");
    assert!(lp[0] < lp[1], "lp={lp:?}");
}

#[test]
fn model_text_reads_as_its_folded_form() {
    let _g = lock_lm();
    let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open english.sblm");
    let mut same = |context: &str, plain: &str| {
        let a = model
            .score(
                context,
                "dont",
                &["don't".into(), "dont".into()],
                false,
                None,
                false,
                None,
                None,
            )
            .expect("score a");
        let b = model
            .score(
                plain,
                "dont",
                &["don't".into(), "dont".into()],
                false,
                None,
                false,
                None,
                None,
            )
            .expect("score b");
        for i in 0..a.len() {
            assert!((a[i] - b[i]).abs() <= 0.02, "{context:?}: a={a:?} b={b:?}");
        }
        let x = model.next_words(context, 3).expect("next x");
        let y = model.next_words(plain, 3).expect("next y");
        assert_eq!(x.len(), y.len(), "{context:?}");
        for i in 0..x.len() {
            assert_eq!(x[i].word, y[i].word, "{context:?}");
        }
    };
    same("Hello.\u{00a0}", "Hello.");
    same("Hello.\u{202f}", "Hello. ");
    same("Wait\u{2026} ", "Wait... ");

    let a = model
        .score(
            "I F\u{00c9}EL ",
            "ILL",
            &["I'LL".into(), "ILL".into()],
            true,
            None,
            false,
            None,
            None,
        )
        .expect("score accent caps");
    let b = model
        .score(
            "I FEEL ",
            "ILL",
            &["I'LL".into(), "ILL".into()],
            true,
            None,
            false,
            None,
            None,
        )
        .expect("score plain caps");
    for i in 0..a.len() {
        assert!((a[i] - b[i]).abs() <= 0.02, "a={a:?} b={b:?}");
    }

    let lp = model
        .score(
            "I",
            "dont",
            &["\u{1F600}".into(), "don't".into(), "dont".into()],
            false,
            None,
            false,
            None,
            None,
        )
        .expect("score emoji");
    assert_eq!(lp[0], f32::NEG_INFINITY);
    let lp_ref = model
        .score(
            "I",
            "dont",
            &["don't".into(), "dont".into()],
            false,
            None,
            false,
            None,
            None,
        )
        .expect("score ref");
    assert!((lp[1] - lp_ref[0]).abs() <= 0.02);
}

#[test]
fn model_words_over_a_batch_score_as_in_smaller_calls() {
    let _g = lock_lm();
    let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open english.sblm");
    let pairs = [
        ("zqxjzqxjzqxjzqxjzqxjzqxjzq", "z'qxjzqxjzqxjzqxjzqxjzqxjzq"),
        ("xjzqxjzqxjzqxjzqxjzqxjzqxj", "x'jzqxjzqxjzqxjzqxjzqxjzqxj"),
        ("jzqxjzqxjzqxjzqxjzqxjzqxjz", "j'zqxjzqxjzqxjzqxjzqxjzqxjz"),
    ];
    let mut all: Vec<String> = Vec::new();
    for (a, b) in pairs {
        all.push(a.into());
        all.push(b.into());
    }
    all.push("zq".into());
    let lp = model
        .score("I said", "zq", &all, false, None, false, None, None)
        .expect("batch score");
    for (k, (a, b)) in pairs.iter().enumerate() {
        let alone = model
            .score(
                "I said",
                "zq",
                &[(*a).into(), (*b).into(), "zq".into()],
                false,
                None,
                false,
                None,
                None,
            )
            .expect("alone score");
        assert!((lp[2 * k] - alone[0]).abs() <= 1.0, "{a}");
        assert!((lp[2 * k + 1] - alone[1]).abs() <= 1.0, "{b}");
    }
}

#[test]
fn model_next_words_are_whole_words_contractions_too() {
    let _g = lock_lm();
    let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open english.sblm");
    let mut contraction = false;
    for w in model.next_words("Sorry I", 5).expect("next_words") {
        assert!(!w.word.ends_with('\''), "{}", w.word);
        contraction |= w.word.contains('\'');
    }
    assert!(contraction);
    assert!(model.next_words("Sorry I", 0).expect("n=0").is_empty());

    let words = model.next_words("lol :) ", 3).expect("lol");
    assert!(words.iter().any(|w| w.word == "I"));
    assert!(!words.iter().any(|w| w.word == "i"));

    for w in model.next_words("I THINK ", 5).expect("caps") {
        assert!(
            !w.word.bytes().any(|b| b.is_ascii_lowercase()),
            "{}",
            w.word
        );
        assert!(
            w.word.len() > 1 || w.word == "I" || w.word == "A",
            "{}",
            w.word
        );
    }

    let has_small = |model: &mut EnglishLm, ctx: &str| {
        model
            .next_words(ctx, 5)
            .expect("next_words")
            .iter()
            .any(|w| w.word.bytes().any(|b| b.is_ascii_lowercase()))
    };
    for ctx in ["\u{201c}I ", "OK ", "OK. "] {
        assert!(has_small(&mut model, ctx), "{ctx:?}");
    }
    for w in model.next_words("\u{201c}I ", 5).expect("quote I") {
        assert_ne!(w.word, "don");
    }
    assert!(!has_small(&mut model, "DON'T "));
    assert!(!has_small(&mut model, "hello\nI THINK "));
    assert!(has_small(&mut model, "hello\nTHINK "));
    assert!(has_small(&mut model, "HELLO\nI think "));
}

#[test]
fn decide_a_lone_letter_gets_only_its_capital_and_a_learned_word_stays() {
    let i = vec![LmCandidate::new("I", 1.0), LmCandidate::new("in", 1.0)];
    assert_eq!(
        lm_decide(
            "i",
            &i,
            false,
            &[-1.0, -20.0, -30.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "I"
    );
    assert_eq!(
        lm_decide(
            "i",
            &i,
            false,
            &[-20.0, -1.0, -30.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "i"
    );

    let theyre = vec![
        LmCandidate::new("there", 0.3),
        LmCandidate::new("theyre", 1.0),
    ];
    assert_eq!(
        lm_decide(
            "theyre",
            &theyre,
            true,
            &[-0.1, -13.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "there"
    );
    assert_eq!(
        lm_decide(
            "theyre",
            &theyre,
            true,
            &[-0.1, -13.0],
            true,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "theyre"
    );

    assert_eq!(
        lm_decide(
            "é",
            &[LmCandidate::new("we", 1.0)],
            false,
            &[-1.0, -30.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "é"
    );

    let eas = vec![LmCandidate::new("was", 1.0), LmCandidate::new("Ea's", 1.0)];
    assert_eq!(
        lm_decide(
            "eas",
            &eas,
            false,
            &[-1.0, -2.0, -30.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "was"
    );

    assert_eq!(
        lm_decide(
            "hm",
            &[LmCandidate::new("him", 1.0), LmCandidate::new("h'm", 1.0)],
            false,
            &[-3.0, -4.0, -14.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "him"
    );

    let id = vec![LmCandidate::new("ID", 1.0), LmCandidate::new("id", 1.0)];
    assert_eq!(
        lm_decide(
            "id",
            &id,
            true,
            &[-1.0, -4.0],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "id"
    );
    assert_eq!(
        lm_decide(
            "Id",
            &[LmCandidate::new("ID", 1.0), LmCandidate::new("Id", 1.0)],
            true,
            &[-1.0, -1.5],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES
        )
        .committed,
        "ID"
    );
}

#[test]
fn model_a_long_context_predicts_as_its_window_alone_and_edits_earlier_text_again() {
    let _g = lock_lm();
    let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open model");
    let mut fresh = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open fresh");
    let same = |a: &[sebtype_lm::Word], b: &[sebtype_lm::Word]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| x.word == y.word && (x.log_prob - y.log_prob).abs() <= 0.1)
    };
    let mut filler = String::new();
    while filler.len() < 20_000 {
        filler.push_str("The quick brown fox jumps over the lazy dog. ");
    }

    let mut repeated = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open repeated");
    let _ = repeated.next_words(&filler, 5).expect("repeated 1");
    assert_eq!(
        repeated.window(&format!("{filler}the quick")),
        format!("{} the quick", repeated.window(&filler))
    );
    let _ = repeated
        .next_words(&format!("{filler}the quick"), 5)
        .expect("repeated 2");
    assert_eq!(
        repeated.window(&format!("{filler}the quick brown")),
        format!("{} the quick brown", repeated.window(&filler))
    );

    assert_eq!(
        model.window(&format!("see {} thanks for the", "a".repeat(920))),
        "thanks for the"
    );

    let text = format!("{filler}Thank you very");
    let window = model.window(&text);
    assert!(window.len() >= 450 && window.len() <= 900);
    assert!(text.ends_with(&format!(" {window}")));
    let before = model.next_words(&text, 5).expect("before");
    let more = format!("{text} much for the");
    assert_eq!(model.window(&more), format!("{window} much for the"));
    assert_eq!(
        model.window(&more[more.len() - 1000..]),
        format!("{window} much for the")
    );
    assert!(same(&before, &fresh.next_words(&window, 5).expect("fresh")));

    let mut edited = text.clone();
    let dog_pos = edited.rfind("dog.").unwrap();
    edited.replace_range(dog_pos..dog_pos + 4, "cat!");
    assert_eq!(model.window(&edited).len(), window.len());
    let after = model.next_words(&edited, 5).expect("after");
    assert!(!same(&after, &before));
    let mut fresh2 = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open fresh2");
    assert!(same(
        &after,
        &fresh2.next_words(&edited, 5).expect("fresh2")
    ));
}

#[test]
fn picked_words_are_learned_kept_and_forgotten() {
    let mut f = EnglishFixture::new("picked_learned", false);
    f.type_str("zorbly");
    let idx = f.index_of("zorbly").expect("zorbly");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "zorbly ");
    f.en().set_context("", "", false);
    f.type_str("zorbl");
    assert!(f.lists("zorbly"), "{:?}", f.list());

    f.en().apply_settings(&Settings::default(), false);
    f.en().set_context("", "", false);
    f.type_str("quoxtil");
    let idx = f.index_of("quoxtil").expect("quoxtil");
    f.en().select_at(idx as i32);
    f.en().take_commit();
    f.en().set_context("", "", false);
    f.type_str("quoxti");
    assert!(!f.lists("quoxtil"));

    f.start(String::new(), Duration::ZERO);
    f.type_str("zorbl");
    assert!(f.lists("zorbly"));
    f.en().forget();
    f.type_str("zorbl");
    assert!(!f.lists("zorbly"));
}

#[test]
fn abbreviations_and_ellipses_are_not_sentence_starts_when_learning() {
    let mut f = EnglishFixture::new("abbrev_ellipses", false);
    let learn_and_check =
        |f: &mut EnglishFixture, ctx: &str, picked: &str, lower: &str| -> String {
            f.en().set_context(ctx, "", false);
            f.type_str(picked);
            let idx = f.index_of(picked).expect("picked in list");
            f.en().select_at(idx as i32);
            assert_eq!(f.en().take_commit(), format!("{picked} "));
            f.en().set_context("using ", "", false);
            f.type_str(lower);
            f.type_str(" ");
            f.en().take_commit()
        };

    assert_eq!(
        learn_and_check(&mut f, "I met Dr. ", "Zorblex", "zorblex"),
        "Zorblex "
    );
    assert_eq!(
        learn_and_check(&mut f, "apples, etc. ", "Zorbley", "zorbley"),
        "Zorbley "
    );
    assert_eq!(
        learn_and_check(&mut f, "use e.g. ", "Zorblez", "zorblez"),
        "Zorblez "
    );
    assert_eq!(
        learn_and_check(&mut f, "wait... ", "Zorbleq", "zorbleq"),
        "Zorbleq "
    );

    assert_eq!(
        learn_and_check(&mut f, "I saw a cat. ", "Zorblew", "zorblew"),
        "zorblew "
    );
    assert_eq!(
        learn_and_check(&mut f, "I heard pop. ", "Zorblev", "zorblev"),
        "zorblev "
    );
    assert_eq!(
        learn_and_check(&mut f, "Done! ", "Zorbleu", "zorbleu"),
        "zorbleu "
    );
    assert_eq!(
        learn_and_check(&mut f, "etc.\n", "Zorblet", "zorblet"),
        "zorblet "
    );

    for _ in 0..4 {
        f.en().set_context("", "", false);
        f.type_str("hello");
        let idx = f.index_of("hello").expect("hello");
        f.en().select_at(idx as i32);
        f.en().take_commit();
    }
    let predict_after = |f: &mut EnglishFixture, ctx: &str| {
        f.en().set_context(ctx, "", false);
        f.list()
    };
    let bos_preds = predict_after(&mut f, "");
    let mid_preds = predict_after(&mut f, "apples, ");
    assert!(bos_preds.iter().any(|w| w == "hello"), "{bos_preds:?}");
    assert!(!mid_preds.iter().any(|w| w == "hello"), "{mid_preds:?}");
    for ctx in ["I met Dr. ", "apples, etc. ", "use e.g. ", "wait... "] {
        assert_eq!(predict_after(&mut f, ctx), mid_preds, "{ctx:?}");
    }
    for ctx in ["I saw a cat. ", "I heard pop. ", "Done! ", "I met Jan. "] {
        assert_eq!(predict_after(&mut f, ctx), bos_preds, "{ctx:?}");
    }
}

#[test]
fn words_learned_after_a_curly_apostrophe_follow_it_with_either() {
    let mut f = EnglishFixture::new("curly_learn", false);
    for i in 0..16 {
        f.en().set_context("", "", false);
        f.type_str("I will zorblb ");
        if i < 4 {
            f.en().set_context("", "", false);
            f.type_str("I can’t zorbla ");
            f.en().set_context("", "", false);
            f.type_str("The kids’ zorbla ");
        }
    }
    for ctx in ["I can't ", "I can’t ", "The kids' ", "The kids’ ", "I saw "] {
        f.en().set_context(ctx, "", false);
        f.type_str("zorbl");
        let shown = f.list();
        let expected = if ctx == "I saw " { "zorblb" } else { "zorbla" };
        assert_eq!(shown[0], expected, "{ctx:?} {shown:?}");
        f.en().clear();
    }
}

#[test]
fn a_private_field_keeps_learned_words_and_learns_no_new_ones() {
    let mut f = EnglishFixture::new("private_field", false);
    let en_box = Mutex::new(Some(f.take_engine()));
    let mut core = Core::new(
        Box::new(move |lang| {
            if lang == Lang::English {
                en_box.lock().unwrap().take()
            } else {
                None
            }
        }),
        Settings::default(),
        default_clock(),
    );

    let type_in = |core: &mut Core, s: &str| {
        core.set_context("", "", false);
        for ch in s.chars() {
            core.key(&Key::press(char_sym(ch), 0));
            core.settle();
        }
    };
    let listed = |core: &mut Core, word: &str| -> Option<usize> {
        core.candidates(20).iter().position(|c| c.text == word)
    };
    let pick = |core: &mut Core, word: &str| {
        type_in(core, word);
        let idx = listed(core, word).expect("word listed");
        core.select_candidate(idx as i32);
        assert_eq!(core.take_commit(), format!("{word} "));
    };
    let suggests = |core: &mut Core, typed: &str, word: &str| -> bool {
        type_in(core, typed);
        listed(core, word).is_some()
    };

    pick(&mut core, "zorbly");
    core.set_field(Field::Text, false);
    assert!(!core.field_learning());
    assert!(suggests(&mut core, "zorbl", "zorbly"));
    pick(&mut core, "quoxtil");
    assert!(!suggests(&mut core, "quoxti", "quoxtil"));
    core.set_field(Field::Text, true);
    pick(&mut core, "quoxtil");
    assert!(suggests(&mut core, "quoxti", "quoxtil"));
}

#[test]
fn todays_learned_words_are_taken_in_once() {
    let mut f = EnglishFixture::new("legacy_ver4", false);
    f.en = None;
    let legacy = f.dir.path().join("UserHistoryDictionary.en_US.dict");
    copy_dir_all(&en_legacy_history_path(), &legacy);
    f.start(String::new(), Duration::ZERO);
    f.type_str("zorbl");
    assert!(f.lists("zorbleq"), "{:?}", f.list());
    assert!(!legacy.exists());

    f.start(String::new(), Duration::ZERO);
    f.type_str("zorbl");
    assert!(f.lists("zorbleq"));
}

#[test]
fn offensive_words_are_never_suggested_or_learned() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("offensive", true);
    let type_ranked = |f: &mut EnglishFixture, s: &str| {
        let readies = f.ready_count();
        f.type_str(s);
        assert!(f.ready(readies));
    };
    f.load_model();
    type_ranked(&mut f, "fuc");
    assert!(!f.lists("fuck"), "{:?}", f.list());
    let idx = f.index_of("fuc").expect("fuc");
    f.en().select_at(idx as i32);
    f.en().take_commit();

    type_ranked(&mut f, "fuck");
    let idx = f.index_of("fuck").expect("fuck typed");
    f.en().select_at(idx as i32);
    f.en().take_commit();

    f.en().set_context("", "", false);
    type_ranked(&mut f, "fuc");
    assert!(!f.lists("fuck"), "{:?}", f.list());
}

#[test]
fn email_domains_follow_the_at() {
    let mut f = EnglishFixture::new("email_domains", false);
    f.type_str("me");
    assert!(!f.type_str("@"));
    assert_eq!(f.en().take_commit(), "me");
    f.type_str("gm");
    assert_eq!(f.list()[0], "gmail.com");
    assert_eq!(f.en().highlighted(), -1);
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "gmail.com");

    f.en().set_field(Field::Plain);
    assert!(!f.type_str("a@ou"));
    assert_eq!(f.list()[0], "outlook.com");
    f.en().select_at(0);
    assert_eq!(f.en().take_edit().delete_before, 2);
    assert_eq!(f.en().take_commit(), "outlook.com");

    f.en().set_field(Field::Password);
    assert!(!f.type_str("teh"));
    assert!(f.list().is_empty());
}

#[test]
fn punctuation_after_a_pick_joins_the_word() {
    let mut f = EnglishFixture::new("punct_join", false);
    f.type_str("hello");
    let idx = f.index_of("hello").expect("hello");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "hello ");
    assert!(f.type_str("."));
    assert_eq!(f.en().take_edit().delete_before, 1);
    assert_eq!(f.en().take_commit(), ". ");

    f.type_str("ok ");
    f.en().take_commit();
    assert!(f.type_str("."));
    assert_eq!(f.en().take_edit().delete_before, 0);
    assert_eq!(f.en().take_commit(), ".");
}

#[test]
fn backspace_right_after_a_correction_puts_back_what_was_typed() {
    let mut f = EnglishFixture::new("revert_bs", false);
    f.type_str("teh ");
    assert_eq!(f.en().take_commit(), "the ");
    assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(f.en().take_edit().delete_before, 4);
    assert_eq!(f.en().take_commit(), "");
    assert_eq!(f.en().preedit().text(), "teh");
    f.en().settle();
    assert!(f.lists("the"));
    assert_eq!(f.en().highlighted(), -1);
    f.type_str("x");
    assert_eq!(f.en().take_commit(), "teh ");
    assert_eq!(f.en().preedit().text(), "x");
    f.en().clear();

    f.type_str("teh.");
    assert_eq!(f.en().take_commit(), "the.");
    assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(f.en().take_edit().delete_before, 4);
    assert_eq!(f.en().take_commit(), "teh.");
    assert!(!f.en().composing());

    f.type_str("teh ");
    f.en().take_commit();
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    f.en().take_edit();
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "teh ");

    for (keys, commit, preedit) in [
        ("1", "teh ", ""),
        ("@", "teh ", ""),
        ("\"", "teh \"", ""),
        ("(", "teh", ""),
        ("'", "", "teh'"),
        (")x", "teh) ", "x"),
        (")1", "teh) ", ""),
    ] {
        f.reset_user_dir();
        f.start(String::new(), Duration::ZERO);
        f.type_str("teh ");
        assert_eq!(f.en().take_commit(), "the ");
        f.en().key(&Key::press(keysym::BACK_SPACE, 0));
        assert_eq!(f.en().take_edit().delete_before, 4);
        f.type_str(keys);
        assert_eq!(f.en().take_commit(), commit, "keys={keys:?}");
        assert_eq!(f.en().preedit().text(), preedit, "keys={keys:?}");
    }

    let revert_after = |f: &mut EnglishFixture, before: &str| {
        f.reset_user_dir();
        f.start(String::new(), Duration::ZERO);
        f.en().set_context(before, "", false);
        f.type_str("teh ");
        assert_eq!(f.en().take_commit(), "the ");
        f.en().key(&Key::press(keysym::BACK_SPACE, 0));
        assert_eq!(f.en().take_edit().delete_before, 4);
    };

    revert_after(&mut f, "");
    f.en().key(&Key::press(char_sym('’'), 0));
    assert_eq!(f.en().take_commit(), "");
    assert_eq!(f.en().preedit().text(), "teh’");

    revert_after(&mut f, "Ж\"");
    f.type_str("\"");
    assert_eq!(f.en().take_commit(), "teh \"");
}

#[test]
fn backspace_after_a_correction_undoes_it_only_right_after() {
    let mut f = EnglishFixture::new("revert_only_right_after", false);
    let backspace_reverts = |f: &mut EnglishFixture| -> bool {
        f.en().take_commit();
        f.en().key(&Key::press(keysym::BACK_SPACE, 0));
        let e = f.en().take_edit();
        e.delete_before > 0 || f.en().take_commit() == "teh "
    };

    f.type_str("teh ");
    f.type_str("a");
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    assert!(!backspace_reverts(&mut f));
    assert_eq!(f.en().preedit().text(), "the");
    f.en().clear();

    f.type_str("teh ");
    f.en().set_context("the ", "", false);
    assert!(!backspace_reverts(&mut f));
    f.en().clear();

    f.type_str("teh ");
    f.en().set_field(Field::Text);
    assert!(!backspace_reverts(&mut f));
    f.en().clear();

    f.type_str("teh");
    let idx = f.index_of("the").expect("the");
    f.en().select_at(idx as i32);
    assert!(!backspace_reverts(&mut f));
}

#[test]
fn a_cursor_put_into_a_word_reopens_it() {
    let mut f = EnglishFixture::new("reopen_word", false);
    f.en().set_context("I like teh", " cat", false);
    let mut e = f.en().take_edit();
    assert!(e.recompose);
    assert_eq!(e.compose_before, 3);
    assert_eq!(e.compose_after, 0);
    assert_eq!(f.en().preedit().text(), "teh");
    assert!(f.lists("the"));
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "teh ");

    f.en().set_context("I like t", "eh cat", false);
    e = f.en().take_edit();
    assert_eq!(e.compose_before, 1);
    assert_eq!(e.compose_after, 2);
    assert_eq!(f.en().preedit().text(), "teh");
    let idx = f.index_of("the").expect("the");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "the");
    assert_eq!(f.en().take_edit().cursor, 1);

    f.en().set_context("I like t", "eh cat", false);
    f.en().take_edit();
    f.type_str("o");
    e = f.en().take_edit();
    assert!(e.recompose);
    assert_eq!(e.compose_before, 1);
    assert_eq!(e.compose_after, 0);
    assert_eq!(f.en().preedit().text(), "to");

    f.en().set_context("I like teh", "", true);
    assert!(!f.en().composing());
    f.en().set_field(Field::Password);
    f.en().set_context("I like teh", "", false);
    assert!(!f.en().composing());
}

#[test]
fn the_phones_options_turn_corrections_off_add_personal_words_and_type_double_space_periods() {
    let mut f = EnglishFixture::new("phone_options", false);
    let mut s = Settings {
        autocorrect: false,
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);
    f.type_str("teh ");
    assert_eq!(f.en().take_commit(), "teh ");

    s.autocorrect = true;
    s.double_space_period = true;
    s.english_words = vec![PersonalWord {
        word: "zorblax".into(),
        frequency: 250,
        shortcut: String::new(),
    }];
    f.en().apply_settings(&s, true);
    f.type_str("zorbl");
    assert!(f.lists("zorblax"));
    f.en().clear();

    f.type_str("ok ");
    f.en().take_commit();
    assert!(f.type_str(" "));
    assert_eq!(f.en().take_edit().delete_before, 1);
    assert_eq!(f.en().take_commit(), ". ");
    assert!(f.type_str(" "));
    assert_eq!(f.en().take_edit().delete_before, 0);
    assert_eq!(f.en().take_commit(), " ");
}

#[test]
fn a_personal_words_shortcut_offers_it_without_correcting_to_it() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("personal_shortcut", false);
    let s = Settings {
        english_words: vec![
            PersonalWord {
                word: "plimbo vexter".into(),
                frequency: 250,
                shortcut: "qvz".into(),
            },
            PersonalWord {
                word: "because".into(),
                frequency: 250,
                shortcut: "becuase".into(),
            },
        ],
        ..Settings::default()
    };

    for model in [String::new(), en_model_path()] {
        let readies = f.ready_count();
        f.start(model.clone(), Duration::ZERO);
        f.en().apply_settings(&s, true);
        if !model.is_empty() {
            f.type_str("a");
            f.en().key(&Key::press(keysym::BACK_SPACE, 0));
            assert!(f.ready(readies));
        }
        for (typed, word, committed) in [
            ("qvz", "plimbo vexter", "qvz "),
            ("Qvz", "Plimbo vexter", "Qvz "),
            ("qvx", "plimbo vexter", "qvx "),
            ("becuase", "because", "becuase "),
            ("becaus", "", "because "),
        ] {
            f.type_str(&typed[..typed.len() - 1]);
            let ranked = f.ready_count();
            f.type_str(&typed[typed.len() - 1..]);
            if !model.is_empty() {
                assert!(f.ready(ranked));
            }
            if !word.is_empty() {
                assert_eq!(f.index_of(word), Some(1), "{:?}", f.list());
            }
            f.type_str(" ");
            assert_eq!(f.en().take_commit(), committed, "model={model:?}");
            f.en().clear();
        }
    }
}

#[test]
fn a_personal_word_that_is_also_a_shortcut_stays_a_word() {
    let mut f = EnglishFixture::new("personal_word_and_shortcut", false);
    let word = PersonalWord {
        word: "zorblax".into(),
        frequency: 250,
        shortcut: String::new(),
    };
    let phrase = PersonalWord {
        word: "plimbo vexter".into(),
        frequency: 250,
        shortcut: "zorblax".into(),
    };
    for words in [vec![word.clone(), phrase.clone()], vec![phrase, word]] {
        let s = Settings {
            english_words: words,
            ..Settings::default()
        };
        f.en().apply_settings(&s, true);
        f.type_str("zorbl");
        assert!(f.lists("zorblax"), "{:?}", f.list());
        f.en().clear();
        f.type_str("zorblax");
        assert!(f.lists("plimbo vexter"), "{:?}", f.list());
        f.en().clear();
    }
}

#[test]
fn english_t9_decodes_words_contractions_and_completions() {
    let mut f = EnglishFixture::new("t9_basic", false);
    f.en().set_keys(Keys::NineKey, false);

    f.type_str("43556");
    assert_eq!(f.en().preedit().text(), "hello");
    assert_eq!(f.list()[0], "hello");
    assert_eq!(f.en().highlighted(), 0);
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "hello ");

    f.type_str("843");
    assert_eq!(f.en().preedit().text(), "the");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "the ");

    f.en().set_context("I ", "", false);
    f.type_str("3668");
    assert!(f.lists("don't"), "{:?}", f.list());
    assert_eq!(f.list()[0], "don't");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "don't ");

    f.en().set_context("I ", "", false);
    f.type_str("366'");
    assert_eq!(f.en().preedit().text(), "don'");
    assert!(f.lists("don't"), "{:?}", f.list());
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "don' ");

    f.en().set_context("I ", "", false);
    f.type_str("366'8");
    assert_eq!(f.list()[0], "don't");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "don't ");

    f.en().set_context("", "", false);
    f.type_str("87");
    assert!(f.lists("us"), "{:?}", f.list());
    assert!(f.lists("US"), "{:?}", f.list());
    f.en().clear();

    f.en().set_context("", "", false);
    f.type_str("43556");
    assert_eq!(f.en().preedit().text(), "hello");
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    f.en().settle();
    assert!(f.lists("hello"), "{:?}", f.list());
    f.en().clear();

    f.type_str("4676782");
    assert_eq!(f.en().preedit().text(), "importa");
    assert!(f.lists("important"), "{:?}", f.list());
    assert_eq!(f.en().highlighted(), -1);
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "importa ");

    f.en().set_context("", "", false);
    f.type_str("43556");
    assert_eq!(f.en().preedit().text(), "hello");
    f.en().move_cursor(2);
    assert!(!f.en().composing());
    assert!(!f.en().key(&Key::press(keysym::BACK_SPACE, 0)));

    f.en().set_keys(Keys::Letters, false);
    assert!(!f.en().key(&Key::press(b'4' as u32, 0)));
    assert!(!f.en().composing());

    f.en().set_context("", "", false);
    f.type_str("import");
    assert!(!f.lists("importa"), "{:?}", f.list());
    f.en().clear();
}

#[test]
fn english_t9_context_disambiguates_with_language_model() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("t9_lm", true);
    f.en().set_keys(Keys::NineKey, false);
    f.type_str("4");
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    assert!(f.ready(0));

    let decode_in_context = |f: &mut EnglishFixture, ctx: &str, digits: &str| {
        f.en().set_context(ctx, "", false);
        let bytes = digits.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            f.en().key(&Key::press(b as u32, 0));
            if i + 1 < bytes.len() {
                f.en().settle();
            }
        }
        let before = f.ready_count();
        f.en().settle();
        assert!(f.ready(before), "{ctx} + {digits}");
        let shown = f.list();
        f.type_str(" ");
        (f.en().take_commit(), shown)
    };

    let (commit, shown) = decode_in_context(&mut f, "Let's ", "46");
    assert_eq!(commit, "go ", "{shown:?}");

    let (commit, shown) = decode_in_context(&mut f, "I live ", "46");
    assert_eq!(commit, "in ", "{shown:?}");

    let (commit, shown) = decode_in_context(&mut f, "I ", "3668");
    assert_eq!(commit, "don't ", "{shown:?}");

    f.en().set_context("See you ", "", false);
    f.type_str("86667769");
    assert_eq!(f.list()[0], "tomorrow");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "tomorrow ");

    f.en().set_context("", "", false);
    for d in b"43556" {
        f.en().key(&Key::press(*d as u32, 0));
    }
    assert_eq!(f.en().preedit().text(), "hello");
    assert_eq!(f.list()[0], "hello");

    f.en().key(&Key::press(b'7' as u32, 0));
    assert_ne!(f.en().preedit().text(), "hello");
    assert!(!f.lists("hello"));

    f.en().key(&Key::press(b'2' as u32, 0));
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "");
    assert!(f.en().composing());
    f.en().clear();
}

#[test]
fn english_t9_capitalization_shift_and_caps_lock() {
    let mut f = EnglishFixture::new("t9_caps", false);
    f.en().set_keys(Keys::NineKey, false);

    f.en().key(&Key::press(b'4' as u32, modifier::SHIFT));
    f.en().settle();
    f.type_str("3556");
    assert_eq!(f.en().preedit().text(), "Hello");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "Hello ");

    for d in b"43556" {
        f.en().key(&Key::press(*d as u32, modifier::SHIFT));
        f.en().settle();
    }
    assert_eq!(f.en().preedit().text(), "HELLO");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "HELLO ");

    f.en().set_context("", "", false);
    f.en().key(&Key::press(b'3' as u32, modifier::SHIFT));
    f.en().settle();
    f.type_str("668");
    assert_eq!(f.list()[0], "Don't");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "Don't ");

    let s = Settings {
        english_words: vec![PersonalWord {
            word: "iPhone".into(),
            frequency: 250,
            shortcut: String::new(),
        }],
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);
    f.en().set_context("", "", false);
    f.en().key(&Key::press(b'4' as u32, modifier::SHIFT));
    f.en().settle();
    f.type_str("74663");
    assert_eq!(f.list()[0], "iPhone");
    f.en().clear();

    for d in b"474663" {
        f.en().key(&Key::press(*d as u32, modifier::SHIFT));
        f.en().settle();
    }
    assert_eq!(f.list()[0], "IPHONE");
    f.en().clear();

    f.en().set_context("", "", false);
    f.type_str("4355O");
    assert_eq!(f.en().preedit().text(), "hellO");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "hellO ");

    f.en().set_context("", "", false);
    f.type_str("999O");
    assert!(f.en().preedit().text().ends_with('O'));
    f.type_str(" ");
    assert!(f.en().take_commit().ends_with("O "));
}

#[test]
fn english_t9_personal_words_learned_words_and_oov_fallback() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("t9_personal", true);
    f.en().set_keys(Keys::NineKey, false);
    f.type_str("4");
    f.en().key(&Key::press(keysym::BACK_SPACE, 0));
    assert!(f.ready(0));

    let s = Settings {
        english_words: vec![
            PersonalWord {
                word: "SebType".into(),
                frequency: 250,
                shortcut: String::new(),
            },
            PersonalWord {
                word: "On my way!".into(),
                frequency: 250,
                shortcut: "omw".into(),
            },
        ],
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);

    f.en().set_context("Using ", "", false);
    f.type_str("7328973");
    assert_eq!(f.list()[0], "SebType");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "SebType ");

    f.en().set_context("right ", "", false);
    f.type_keys_no_settle("669");
    let before_sc = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_sc));
    let sc_list = f.list();
    assert_eq!(sc_list[0], "now", "{sc_list:?}");
    assert!(f.lists("On my way!"), "{sc_list:?}");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "now ");

    f.en().set_context("right ", "", false);
    f.type_keys_no_settle("669");
    let before_pick = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_pick));
    let idx = f.index_of("On my way!").expect("On my way!");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "On my way! ");

    f.en().set_context("Meet ", "", false);
    f.type_str("Zorbleq");
    assert_eq!(f.en().preedit().text(), "Zorbleq");
    assert_eq!(f.list()[0], "Zorbleq");
    f.en().select_at(0);
    assert_eq!(f.en().take_commit(), "Zorbleq ");

    f.en().set_context("Meet ", "", false);
    f.type_str("9672537");
    assert!(f.lists("Zorbleq"));
    assert_eq!(f.list()[0], "Zorbleq");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "Zorbleq ");

    f.en().set_context("", "", false);
    f.type_str("999999");
    let fallback = f.en().preedit().text();
    assert_eq!(fallback.len(), 6);
    let oov = f.list();
    assert_eq!(oov[0], fallback, "{oov:?}");
    assert!(f.index_of("999999").is_some(), "{oov:?}");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), format!("{fallback} "));

    f.en().set_context("", "", false);
    f.type_str("999999");
    let digit_idx = f.index_of("999999").expect("999999");
    f.en().select_at(digit_idx as i32);
    assert_eq!(f.en().take_commit(), "999999 ");

    f.en().set_keys(Keys::Letters, false);
    f.en().set_context("", "", false);
    let before_oov_check = f.ready_count();
    f.type_str(&fallback[..5]);
    assert!(f.ready(before_oov_check));
    assert!(!f.lists(&fallback));
    assert!(!f.lists("999999"));
    f.en().clear();

    f.en().set_keys(Keys::NineKey, false);
    f.en().set_context("", "", false);
    let long_word = "z".repeat(48);
    f.type_str(&long_word);
    assert_eq!(f.en().preedit().text(), long_word);
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), format!("{long_word} "));

    f.en().set_context("", "", false);
    f.type_str(&format!("43556{}", "9".repeat(43)));
    assert!(f.en().preedit().text().starts_with("hello"));
    assert_eq!(f.en().preedit().text().len(), 48);
    f.en().clear();

    f.en().set_context("Meet ", "", false);
    f.en().key(&Key::press(b'B' as u32, 0));
    f.en().key(&Key::press(b'o' as u32, 0));
    let before_learn_bo = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_learn_bo));
    let bo_idx = f.index_of("Bo").expect("Bo");
    f.en().select_at(bo_idx as i32);
    assert_eq!(f.en().take_commit(), "Bo ");

    f.en().set_context("I ", "", false);
    f.type_keys_no_settle("26");
    let before_bo = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_bo));
    let bo_list = f.list();
    assert_eq!(bo_list[0], "am", "{bo_list:?}");
    assert!(f.lists("Bo"), "{bo_list:?}");
    f.type_str(" ");
    assert_eq!(f.en().take_commit(), "am ");

    f.start(String::new(), Duration::ZERO);
    f.en().set_keys(Keys::NineKey, false);
    f.type_str("9672537");
    assert!(f.lists("Zorbleq"));
    f.en().clear();
    f.en().set_keys(Keys::Letters, false);
    f.type_str(&fallback[..5]);
    assert!(!f.lists(&fallback));
    f.en().clear();
}

#[test]
fn utf8_safe_context_slice_password_forget_hygiene_and_session_cache_shield() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("utf8_session", true);

    // 1. UTF-8 safe setContext slicing past CONTEXT_CHARS (1000 bytes) on 3-byte & 4-byte UTF-8 text.
    let mut long_utf8 = String::new();
    for _ in 0..400 {
        long_utf8.push_str("😀中");
    }
    long_utf8.push_str("hello");
    f.en().set_context(&long_utf8, "", false);
    assert_eq!(f.en().preedit().text(), "hello");
    f.en().clear();

    // 2. Privacy hygiene: Field::Password ignores keystrokes & forget() clears context even with empty userDir.
    {
        let mut isolated = make_english(
            EnglishPaths {
                dictionary: en_dict_path(),
                model: en_model_path(),
                user_dir: String::new(),
                ..EnglishPaths::default()
            },
            None,
        );
        isolated.set_context("before ", "", false);
        isolated.set_field(Field::Password);
        for ch in "secret ".chars() {
            assert!(!isolated.key(&Key::press(char_sym(ch), 0)));
        }
        isolated.set_field(Field::Text);
        assert!(!isolated.key(&Key::press(keysym::BACK_SPACE, 0)));
        assert!(!isolated.composing());
        assert!(isolated.preedit().text().is_empty());

        isolated.set_context("private text ", "", false);
        isolated.forget();
        assert!(!isolated.key(&Key::press(keysym::BACK_SPACE, 0)));
        assert!(!isolated.composing());
    }

    // 3. Cross-Enter RecentContext & 1-commit SessionCache shield.
    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(5000))));
    rc.record_turn("app.notes", "Let us benchmark the new renderer tomorrow");
    rc.record_commit("app.notes", "Kestrelix", "kestrelix", Lang::English);
    rc.record_commit("app.notes", "Zorblix", "zorblix", Lang::Chinese);

    f.en().set_recent_context(None, "");
    let before_empty_no_rc = f.ready_count();
    f.en().set_context("", "", false);
    assert!(f.ready(before_empty_no_rc));
    let empty_next_no_rc = f.list();

    let before_live_no_rc = f.ready_count();
    f.en().set_context("We can run the ", "", false);
    assert!(f.ready(before_live_no_rc));
    let live_next_no_rc = f.list();

    let before_composed = f.ready_count();
    f.en().set_context(
        "Let us benchmark the new renderer tomorrow\nWe can run the ",
        "",
        false,
    );
    assert!(f.ready(before_composed));
    let live_next_composed = f.list();

    f.en()
        .set_recent_context(Some(Arc::clone(&rc)), "app.notes");
    let before_empty = f.ready_count();
    f.en().set_context("", "", false);
    assert!(f.ready(before_empty));
    let empty_next = f.list();
    assert!(!empty_next.is_empty());
    assert_eq!(empty_next, empty_next_no_rc);

    let before_live_rc = f.ready_count();
    f.en().set_context("We can run the ", "", false);
    assert!(f.ready(before_live_rc));
    let live_next_rc = f.list();
    assert_eq!(live_next_rc, live_next_composed);
    assert_ne!(live_next_rc, live_next_no_rc);

    // 1-commit SessionCache autocorrect shield.
    f.en().set_context("Using ", "", false);
    f.type_str("kestrelix");
    let before_rank = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_rank));
    f.en().key(&Key::press(b' ' as u32, 0));
    let committed = f.en().take_commit();
    assert!(
        committed == "kestrelix " || committed == "Kestrelix ",
        "Unexpected autocorrect: {committed:?}"
    );

    // Prefix completion from 1-commit SessionCache.
    f.en().set_context("Try ", "", false);
    f.type_str("kestr");
    let before_pref = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_pref));
    assert!(f.lists("Kestrelix"), "{:?}", f.list());

    // Mid-composition scope revocation immediately drops cached "Kestrelix".
    let before_revoke = f.ready_count();
    f.en().set_recent_context(Some(Arc::clone(&rc)), "");
    assert!(!f.lists("Kestrelix"));
    assert!(f.ready(before_revoke));
    assert!(!f.lists("Kestrelix"));
    f.en().clear();

    // Chinese-tagged entry ("Zorblix") MUST NOT appear as an English 1-commit completion.
    f.en()
        .set_recent_context(Some(Arc::clone(&rc)), "app.notes");
    f.en().set_context("Try ", "", false);
    f.type_str("zorbl");
    let before_zh_tag = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_zh_tag));
    assert!(!f.lists("Zorblix"), "{:?}", f.list());
    f.en().clear();

    // App boundary clearing via Core::focus_app().
    {
        let core_settings = Settings {
            languages: vec![Lang::English],
            ..Settings::default()
        };
        let dict = en_dict_path();
        let mut en_core = Core::new(
            Box::new(move |l| {
                if l != Lang::English {
                    return None;
                }
                Some(make_english(
                    EnglishPaths {
                        dictionary: dict.clone(),
                        ..EnglishPaths::default()
                    },
                    None,
                ))
            }),
            core_settings,
            default_clock(),
        );
        en_core.focus_app("app.a", false);
        for ch in "hello ".chars() {
            en_core.key(&Key::press(char_sym(ch), 0));
        }
        assert_eq!(en_core.take_commit(), "hello ");
        en_core.focus_app("app.b", false);
        assert!(!en_core.key(&Key::press(keysym::BACK_SPACE, 0)));
        assert!(en_core.preedit().text().is_empty());
    }

    // Verify Kestrelix did NOT leak across apps or into validated persistent history.
    f.en()
        .set_recent_context(Some(Arc::clone(&rc)), "app.other");
    f.en().set_context("Try ", "", false);
    f.type_str("kestr");
    let before_other = f.ready_count();
    f.en().settle();
    assert!(f.ready(before_other));
    assert!(!f.lists("Kestrelix"), "{:?}", f.list());
    f.en().clear();
}

#[test]
fn en_decoder_context_boost_promotes_completions_and_typos_safely() {
    let _g = lock_lm();
    let mut dict = EnDict::new();
    assert!(dict.open_file(en_dict_path(), 0, 0));
    let prox = ProximityMap::new();
    let sc = [b's' as u32, b'c' as u32];
    let xs = [-1, -1];
    let ys = [-1, -1];

    let baseline = suggest_en_dict(&dict, &prox, &sc, &xs, &ys, 18, None);
    assert!(baseline.len() >= 10);
    let mut target_word = String::new();
    let mut base_idx = None;
    for (i, dw) in baseline.iter().enumerate().skip(7) {
        if dw.kind == CandidateKind::Word && dw.word.len() >= 5 {
            target_word = dw.word.clone();
            base_idx = Some(i);
            break;
        }
    }
    let base_idx = base_idx.expect("target word at rank >= 7");

    let boost_cb = |w: &str| if w == target_word { 1.0 } else { 0.0 };
    let boosted = suggest_en_dict(&dict, &prox, &sc, &xs, &ys, 18, Some(&boost_cb));
    let boosted_idx = boosted
        .iter()
        .position(|d| d.word == target_word)
        .expect("boosted word present");
    assert!(
        boosted_idx < 6,
        "Expected contextBoost to promote {target_word:?} from rank {base_idx} into top 6, got {boosted_idx}"
    );

    // Exact-word preservation.
    let form = [b'f' as u32, b'o' as u32, b'r' as u32, b'm' as u32];
    let fxs = [-1; 4];
    let fys = [-1; 4];
    let form_base = suggest_en_dict(&dict, &prox, &form, &fxs, &fys, 10, None);
    let from_cb = |w: &str| if w == "from" { 1.0 } else { 0.0 };
    let form_boost = suggest_en_dict(&dict, &prox, &form, &fxs, &fys, 10, Some(&from_cb));
    assert!(!form_boost.is_empty());
    assert_eq!(form_boost[0].word, "form");
    assert!(form_boost[0].score > SCORE_SCALE);
    let find_score = |v: &[sebtype_english::DecoderWord], w: &str| {
        v.iter()
            .find(|d| d.word == w)
            .map(|d| d.score)
            .unwrap_or(-1)
    };
    let from_base_score = find_score(&form_base, "from");
    let from_boost_score = find_score(&form_boost, "from");
    assert!(from_base_score > 0);
    assert!(from_boost_score > from_base_score);

    // Autocorrect safety on distant non-word.
    let junk = [
        b'x' as u32,
        b'z' as u32,
        b'q' as u32,
        b'w' as u32,
        b't' as u32,
    ];
    let jxs = [-1; 5];
    let jys = [-1; 5];
    let max_cb = |_: &str| 1.0f32;
    let junk_res = suggest_en_dict(&dict, &prox, &junk, &jxs, &jys, 6, Some(&max_cb));
    for c in &junk_res {
        assert!(
            normalized_score(&junk, &c.word, c.score) < 0.15,
            "Candidate {} exceeded autocorrect threshold",
            c.word
        );
    }

    // End-to-end English engine: SessionCache recency AND EnHistoryStore::context_freq promote completion.
    let mut f = EnglishFixture::new("decoder_ctx_boost", true);
    f.load_model();

    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(9000))));
    rc.record_commit("app.enctx", &target_word, "", Lang::English);
    f.en()
        .set_recent_context(Some(Arc::clone(&rc)), "app.enctx");
    f.en().set_context("The ", "", false);
    let before_en = f.ready_count();
    f.type_str("sc");
    assert!(f.ready(before_en));
    assert!(f.lists(&target_word), "{:?}", f.list());
    f.en().clear();
    f.en().set_recent_context(None, "");

    f.en().set_context("quantum ", "", false);
    f.type_str(&format!("{target_word} "));
    let _ = f.en().take_commit();
    f.en().set_context("quantum ", "", false);
    let before_hist = f.ready_count();
    f.type_str("sc");
    assert!(f.ready(before_hist));
    assert!(f.lists(&target_word), "{:?}", f.list());
    f.en().clear();
}

#[test]
fn context_widens_scored_pool_without_false_valid_word_autocorrect() {
    let _g = lock_lm();
    let many: Vec<LmCandidate> = (0..12)
        .map(|i| LmCandidate::new(format!("cand{i}"), 1.0 / (i + 1) as f32))
        .collect();
    assert_eq!(
        lm_ranked_words("typed", &many, SCORED_CANDIDATES).len(),
        SCORED_CANDIDATES + 1
    );
    assert_eq!(
        lm_ranked_words("typed", &many, SCORED_CANDIDATES_WITH_CONTEXT).len(),
        SCORED_CANDIDATES_WITH_CONTEXT + 1
    );

    {
        let mut model = EnglishLm::open(en_model_path(), 1, false, 0, 0).expect("open model");
        let pool = vec![
            LmCandidate::new("coder", 0.50),
            LmCandidate::new("cover", 0.45),
            LmCandidate::new("coded", 0.40),
            LmCandidate::new("coven", 0.35),
            LmCandidate::new("codes", 0.30),
            LmCandidate::new("cofer", 0.25),
            LmCandidate::new("coffee", 0.20),
            LmCandidate::new("coffer", 0.15),
        ];
        let alone = lm_rank(&mut model, "", "cofee", &pool, false, false).expect("alone");
        assert!(!alone.strip.iter().any(|w| w == "coffee"));

        let with_ctx = lm_rank(
            &mut model,
            "I drank a hot cup of ",
            "cofee",
            &pool,
            false,
            false,
        )
        .expect("with_ctx");
        assert!(!with_ctx.strip.is_empty());
        assert_eq!(with_ctx.strip[0], "coffee", "{:?}", with_ctx.strip);
        assert_eq!(with_ctx.committed, "coffee");
    }

    let mut f = EnglishFixture::new("context_widens", true);
    f.load_model();
    for (ctx, word) in [
        ("I am going ", "to"),
        ("The bright ", "LED"),
        ("Everything in the store is on ", "sail"),
        ("She picked a red ", "flour"),
    ] {
        f.en().set_context(ctx, "", false);
        let before = f.ready_count();
        f.type_str(word);
        assert!(f.ready(before));
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), format!("{word} "), "word={word:?}");
    }
}

#[test]
fn mixed_case_words_are_learned_suggested_and_preserved() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("mixed_case", false);

    let type_ranked = |f: &mut EnglishFixture, typed: &str, ctx: &str| {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {typed:?}");
    };

    // 1. Both without and with LM: mixed-case preserved, held-Shift typos & canonical mixed-case dict words corrected.
    for model in [String::new(), en_model_path()] {
        f.reset_user_dir();
        f.start(model.clone(), Duration::ZERO);
        if !model.is_empty() {
            f.load_model();
        }
        let commit_word = |f: &mut EnglishFixture, ctx: &str, typed: &str| -> String {
            if !model.is_empty() {
                type_ranked(f, typed, ctx);
            } else {
                f.en().set_context(ctx, "", false);
                f.type_str(typed);
            }
            f.type_str(" ");
            f.en().take_commit()
        };
        for w in ["SebType", "iPhone", "macOS", "GitHub", "YouTube"] {
            for ctx in ["", "I use "] {
                assert_eq!(
                    commit_word(&mut f, ctx, w),
                    format!("{w} "),
                    "model={} ctx={ctx:?} word={w}",
                    !model.is_empty()
                );
            }
        }
        for (ctx, typed, expected) in [
            ("", "TEh", "The "),
            ("", "WIht", "With "),
            ("", "BEcuase", "Because "),
            ("", "THnaks", "Thanks "),
            ("I ", "DOnt", "Don't "),
            ("", "GItHub", "GitHub "),
        ] {
            assert_eq!(
                commit_word(&mut f, ctx, typed),
                expected,
                "model={} typed={typed}",
                !model.is_empty()
            );
        }
        assert_ne!(commit_word(&mut f, "", "THsi"), "THsi ");
        for (ctx, typed, expected) in [
            ("", "IPhone", "iPhone "),
            ("", "MacOS", "macOS "),
            ("", "EBay", "eBay "),
            ("", "GitHbu", "GitHub "),
        ] {
            assert_eq!(
                commit_word(&mut f, ctx, typed),
                expected,
                "model={} typed={typed}",
                !model.is_empty()
            );
        }
    }

    // 2. Learning SebType at sentence start (both via pick and via 3x Space).
    for learn_by_pick in [true, false] {
        f.reset_user_dir();
        f.start(en_model_path(), Duration::ZERO);
        f.load_model();

        if learn_by_pick {
            type_ranked(&mut f, "SebType", "");
            let idx = f.index_of("SebType").expect("SebType in list");
            f.en().select_at(idx as i32);
            assert_eq!(f.en().take_commit(), "SebType ");
        } else {
            for i in 0..3 {
                type_ranked(&mut f, "SebType", if i == 0 { "" } else { "Done. " });
                f.type_str(" ");
                assert_eq!(f.en().take_commit(), "SebType ");
            }
        }

        f.en().save();
        f.start(en_model_path(), Duration::ZERO);
        f.load_model();

        for (ctx, typed) in [
            ("using ", "sebtype"),
            ("", "Sebtype"),
            ("using ", "Sebtype"),
            ("", "SebType"),
            ("using ", "SebType"),
        ] {
            type_ranked(&mut f, typed, ctx);
            let shown = f.list();
            assert!(
                f.lists("SebType"),
                "learn_by_pick={learn_by_pick} typed={typed} {shown:?}"
            );
            if typed != "Sebtype" {
                assert!(
                    !f.lists("Sebtype"),
                    "Unexpected Sebtype for typed={typed} {shown:?}"
                );
            }
            f.type_str(" ");
            assert_eq!(
                f.en().take_commit(),
                "SebType ",
                "learn_by_pick={learn_by_pick} typed={typed}"
            );
        }

        for (ctx, prefix) in [("using ", "sebt"), ("", "Sebt")] {
            type_ranked(&mut f, prefix, ctx);
            let shown = f.list();
            assert!(f.lists("SebType"), "{prefix} {shown:?}");
            assert!(!f.lists("Sebtype"), "{prefix} {shown:?}");
            let idx = f.index_of("SebType").expect("SebType");
            f.en().select_at(idx as i32);
            assert_eq!(f.en().take_commit(), "SebType ");
        }

        type_ranked(&mut f, "SEBTYPE", "USING ");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "SEBTYPE ");

        type_ranked(&mut f, "sebtpe", "using ");
        assert!(f.lists("SebType"), "{:?}", f.list());
        f.en().clear();

        type_ranked(&mut f, "Hello", "");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "Hello ");
        type_ranked(&mut f, "HELLO", "");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "HELLO ");
        type_ranked(&mut f, "teh", "in ");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "the ");
        type_ranked(&mut f, "dont", "I ");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "don't ");
        type_ranked(&mut f, "i", "and ");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "I ");

        type_ranked(&mut f, "QXpress", "");
        let idx = f.index_of("QXpress").expect("QXpress");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), "QXpress ");
        type_ranked(&mut f, "qxpress", "using ");
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "QXpress ");
    }

    // 3. Stale plain-case history heals cleanly.
    {
        f.reset_user_dir();
        f.start(en_model_path(), Duration::ZERO);
        f.load_model();
        type_ranked(&mut f, "sebtype", "using ");
        let idx = f.index_of("sebtype").expect("sebtype");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), "sebtype ");

        type_ranked(&mut f, "SebType", "");
        assert!(!f.lists("Sebtype"));
        assert_eq!(f.en().highlighted(), -1);
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "SebType ");

        f.en().save();
        f.start(en_model_path(), Duration::ZERO);
        f.load_model();
        type_ranked(&mut f, "Sebtype", "");
        assert!(f.lists("SebType"));
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "SebType ");

        type_ranked(&mut f, "sebt", "using ");
        assert!(f.lists("SebType"));
        assert!(!f.lists("Sebtype"));
        f.en().clear();
    }

    // 4. Personal dictionary mixed-case words & multi-word phrases override stale lowercase history.
    {
        f.reset_user_dir();
        f.start(en_model_path(), Duration::ZERO);
        f.load_model();
        type_ranked(&mut f, "sebtype", "using ");
        let idx = f.index_of("sebtype").expect("sebtype");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), "sebtype ");

        let mut s = Settings {
            english_words: vec![
                PersonalWord {
                    word: "SebType".into(),
                    frequency: 250,
                    shortcut: String::new(),
                },
                PersonalWord {
                    word: "SebType Pro".into(),
                    frequency: 250,
                    shortcut: String::new(),
                },
            ],
            ..Settings::default()
        };
        f.en().apply_settings(&s, true);

        type_ranked(&mut f, "sebtype", "using ");
        assert!(f.lists("SebType"));
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "SebType ");

        type_ranked(&mut f, "Sebtype", "");
        assert!(f.lists("SebType"));
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "SebType ");

        type_ranked(&mut f, "sebt", "using ");
        assert!(f.lists("SebType"));
        assert!(f.lists("SebType Pro"));
        let idx = f.index_of("SebType Pro").expect("SebType Pro");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), "SebType Pro ");

        s.english_words.push(PersonalWord {
            word: "SebType Studio".into(),
            frequency: 250,
            shortcut: "sts".into(),
        });
        f.en().apply_settings(&s, true);
        type_ranked(&mut f, "Sts", "");
        assert!(f.lists("SebType Studio"));
        f.en().clear();
    }

    // 5. EnHistoryStore::learn(..., supersede_plain_case=true) across 48+ targets and reload.
    {
        let dir = TempDir::new("rehash_migrate");
        let mut store = EnHistoryStore::new();
        assert!(store.open(dir.str_path()));
        let mut ctx = NgramContext::default();
        ctx.prev[0] = "using".into();
        ctx.count = 1;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for i in 0..48 {
            store.learn(&ctx, &format!("target{i}"), true, now, false);
        }
        for _ in 0..3 {
            store.learn(&ctx, "sebtype", true, now, false);
        }
        for _ in 0..2 {
            store.learn(&ctx, "Sebtype", true, now, false);
        }
        assert!(store.has("sebtype"));
        assert!(store.has("Sebtype"));

        store.learn(&ctx, "SebType", true, now + 10, true);
        assert!(!store.has("sebtype"));
        assert!(!store.has("Sebtype"));
        assert!(store.has("SebType"));
        let preds = store.predict(&ctx, 5, now + 10);
        assert!(!preds.is_empty());
        assert_eq!(preds[0].word, "SebType");
        assert!(
            store.context_freq(&ctx, "SebType", 0, now + 10)
                > store.context_freq(&ctx, "target0", 0, now + 10)
        );
        assert!(store.save());

        let mut reloaded = EnHistoryStore::new();
        assert!(reloaded.open(dir.str_path()));
        assert!(!reloaded.has("sebtype"));
        assert!(!reloaded.has("Sebtype"));
        assert!(reloaded.has("SebType"));
        let reloaded_preds = reloaded.predict(&ctx, 5, now + 10);
        assert!(!reloaded_preds.is_empty());
        assert_eq!(reloaded_preds[0].word, "SebType");
    }
}

// --- Rust-specific hardening, APK 4-byte alignment, corruption resilience, trim() & Send tests ---

#[test]
fn en_dict_apk_4byte_aligned_subfile_offset_and_buffer() {
    let raw = fs::read(en_dict_path()).expect("read en_US.dict");
    assert!(!raw.is_empty());

    // 1. Open via in-memory buffer.
    let mut mem_dict = EnDict::new();
    assert!(mem_dict.open_buffer(raw.clone()));
    assert!(mem_dict.valid());
    assert!(mem_dict.has("hello"));
    assert!(mem_dict.has("don't"));
    assert!(mem_dict.offensive("fuck"));

    // 2. Open via 4-byte-aligned non-page-aligned APK subfile offset (4096 + 4) + trailing bytes.
    let dir = TempDir::new("apk_offset");
    let container_path = dir.path().join("fake.apk");
    let offset: usize = 4096 + 4;
    let mut blob = vec![0x5Au8; offset];
    blob.extend_from_slice(&raw);
    blob.extend_from_slice(&[0xA5u8; 137]);
    fs::write(&container_path, &blob).expect("write padded apk");

    let mut sub_dict = EnDict::new();
    assert!(sub_dict.open_file(&container_path, offset as i64, raw.len() as i64));
    assert!(sub_dict.valid());
    assert!(sub_dict.has("hello"));
    assert!(sub_dict.has("because"));
    assert!(sub_dict.has("iPhone"));
    assert!(sub_dict.offensive("fuck"));
    assert!(!sub_dict.has("notarealwordxyz"));

    // 3. Invalid offsets / truncated buffers fail cleanly without panicking.
    let mut bad = EnDict::new();
    assert!(!bad.open_file(&container_path, -1, 100));
    assert!(!bad.open_file(&container_path, offset as i64, (raw.len() + 9999) as i64));
    assert!(!bad.open_buffer(vec![0x9B, 0xC1, 0x3A, 0xFE, 0x00]));

    // 4. End-to-end EnglishEngine over the 4-byte-aligned APK subfile.
    let mut eng = EnglishEngine::new(
        EnglishPaths {
            dictionary: container_path.to_string_lossy().into_owned(),
            dictionary_offset: offset as i64,
            dictionary_length: raw.len() as i64,
            ..EnglishPaths::default()
        },
        None,
    );
    for ch in "teh ".chars() {
        eng.key(&Key::press(char_sym(ch), 0));
        eng.settle();
    }
    assert_eq!(eng.take_commit(), "the ");
}

#[test]
fn en_store_corruption_resilience_skew_guards_and_io_error_preservation() {
    let dir = TempDir::new("store_resilience");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // 1. Raw byte-line reading tolerates invalid UTF-8 lines, malformed columns, leading '+',
    //    and a truncated trailing line without '\n', while preserving valid words before & after.
    let mut corrupt = Vec::new();
    corrupt.extend_from_slice(EnHistoryStore::HEADER.as_bytes());
    corrupt.extend_from_slice(format!("W\tzorbleone\t4\t1\t{now}\n").as_bytes());
    corrupt.extend_from_slice(b"W\tbad\xff\xfeutf8\t5\t1\t1700000000\n");
    corrupt.extend_from_slice(b"W\tbadplus\t+5\t1\t1700000000\n");
    corrupt.extend_from_slice(b"W\textracol\t5\t1\t1700000000\textra\n");
    corrupt.extend_from_slice(b"W\tzero\t0\t1\t1700000000\n");
    corrupt.extend_from_slice(format!("W\tfuturemax\t5\t1\t{}\n", i64::MAX).as_bytes());
    corrupt.extend_from_slice(format!("W\tsatcount\t{}\t1\t{now}\n", i32::MAX).as_bytes());
    corrupt.extend_from_slice(format!("B\tusing\t\tfuturemax\t50\t{}\n", i64::MAX).as_bytes());
    corrupt.extend_from_slice(format!("B\tusing\t\tzorbletwo\t3\t{now}\n").as_bytes());
    corrupt.extend_from_slice(format!("W\tzorbletwo\t3\t1\t{now}\n").as_bytes());
    corrupt.extend_from_slice(b"W\ttruncated_no_newline\t5\t1\t17"); // missing trailing '\n'
    fs::write(dir.path().join("en_history.tsv"), &corrupt).expect("write corrupt tsv");

    let mut store = EnHistoryStore::new();
    assert!(store.open(dir.str_path()));
    assert!(store.has("zorbleone"));
    assert!(store.has("zorbletwo"));
    assert!(!store.has("badplus"));
    assert!(!store.has("extracol"));
    assert!(!store.has("zero"));
    assert!(!store.has("truncated_no_newline"));

    // 2. Extreme timestamps (i64::MAX) neither panic nor delete valid history, and saturating_add(1)
    //    handles i32::MAX counts cleanly without overflowing.
    let mut ctx = NgramContext::default();
    ctx.prev[0] = "using".into();
    ctx.count = 1;
    let preds = store.predict(&ctx, 5, now);
    assert!(preds.iter().any(|p| p.word == "zorbletwo"), "{preds:?}");
    assert!(preds.iter().any(|p| p.word == "futuremax"), "{preds:?}");
    assert!(store.context_freq(&ctx, "futuremax", 0, now) > 0);

    // Subsequent learning heals futuremax and saturates satcount cleanly without panic/overflow.
    store.learn(&ctx, "futuremax", true, now, false);
    store.learn(&ctx, "satcount", true, now, false);
    assert!(store.context_freq(&ctx, "futuremax", 0, now) > 0);
    assert!(store.save());

    let mut reloaded = EnHistoryStore::new();
    assert!(reloaded.open(dir.str_path()));
    assert!(reloaded.has("zorbleone"));
    assert!(reloaded.has("zorbletwo"));
    assert!(reloaded.has("futuremax"));
    assert!(reloaded.has("satcount"));

    // 3. Future-stamped history on clock skew (3 days ahead) is preserved across save/reload
    //    with its next-word ranking intact (matching C++).
    let skew_dir = TempDir::new("store_future_skew");
    let mut skew_store = EnHistoryStore::new();
    assert!(skew_store.open(skew_dir.str_path()));
    let future_ts = now + 3 * 86_400;
    for _ in 0..5 {
        skew_store.learn(&ctx, "futuretop", true, future_ts, false);
    }
    for _ in 0..2 {
        skew_store.learn(&ctx, "futuresecond", true, future_ts, false);
    }
    assert!(skew_store.save());

    let mut skew_reloaded = EnHistoryStore::new();
    assert!(skew_reloaded.open(skew_dir.str_path()));
    assert!(skew_reloaded.has("futuretop"));
    assert!(skew_reloaded.has("futuresecond"));
    let skew_preds = skew_reloaded.predict(&ctx, 5, now);
    assert_eq!(skew_preds.len(), 2, "{skew_preds:?}");
    assert_eq!(skew_preds[0].word, "futuretop");
    assert_eq!(skew_preds[1].word, "futuresecond");
    assert!(
        skew_reloaded.context_freq(&ctx, "futuretop", 0, now)
            > skew_reloaded.context_freq(&ctx, "futuresecond", 0, now)
    );

    // 4. Non-NotFound read error preservation & lock-failure refusal:
    //    - Placing a directory at en_history.tsv triggers a non-NotFound error on both Unix and Windows;
    //      open() returns false and save() must not destroy or overwrite the existing entry.
    //    - Placing a directory at en_history.lock fails lock acquisition and refuses save()/forget().
    let err_dir = TempDir::new("store_io_err");
    let sentinel_dir = err_dir.path().join("en_history.tsv");
    fs::create_dir_all(&sentinel_dir).expect("create dir at en_history.tsv");
    let marker = sentinel_dir.join("keep.txt");
    fs::write(&marker, b"do not clobber").expect("write marker");

    let mut err_store = EnHistoryStore::new();
    assert!(!err_store.open(err_dir.str_path()));
    err_store.learn(&ctx, "newword", true, now, false);
    assert!(!err_store.save());
    assert!(
        marker.exists(),
        "existing path must be preserved on non-NotFound read error"
    );

    let lock_err_dir = TempDir::new("store_lock_err");
    let mut lock_store = EnHistoryStore::new();
    assert!(lock_store.open(lock_err_dir.str_path()));
    lock_store.learn(&ctx, "keptword", true, now, false);
    assert!(lock_store.save());
    let lock_path = lock_err_dir.path().join("en_history.lock");
    let _ = fs::remove_file(&lock_path);
    fs::create_dir_all(&lock_path).expect("create dir at en_history.lock");
    lock_store.learn(&ctx, "blockedword", true, now, false);
    assert!(
        !lock_store.save(),
        "save must refuse when lock acquisition fails"
    );
    lock_store.forget();
    assert!(
        !lock_store.forget_error().is_empty(),
        "forget must fail closed on lock error"
    );
    assert!(
        lock_err_dir.path().join("en_history.tsv").exists(),
        "forget must not delete en_history.tsv when lock acquisition fails"
    );

    // 5. Legacy ver4 directory is preserved if reading its .header file fails with an I/O error.
    let legacy_err_dir = TempDir::new("legacy_header_io_err");
    let legacy_sub = legacy_err_dir
        .path()
        .join("UserHistoryDictionary.en_US.dict");
    copy_dir_all(&en_legacy_history_path(), &legacy_sub);
    let mut header_file = None;
    for ent in fs::read_dir(&legacy_sub).expect("read legacy dir") {
        let p = ent.expect("entry").path();
        if p.extension().and_then(|e| e.to_str()) == Some("header") {
            header_file = Some(p);
        }
    }
    let header_file = header_file.expect("legacy .header file");
    fs::remove_file(&header_file).expect("remove header file");
    fs::create_dir_all(&header_file).expect("replace header with dir to trigger read error");
    let mut legacy_store = EnHistoryStore::new();
    assert!(legacy_store.open(legacy_err_dir.str_path()));
    assert!(
        legacy_sub.exists(),
        "legacy ver4 dir must be preserved when .header read fails"
    );
}

#[test]
fn engine_trim_send_bound_and_missing_model_graceful() {
    fn assert_send<T: Send>() {}
    assert_send::<EnglishEngine>();
    assert_send::<Box<dyn Engine>>();

    // Nonexistent / invalid model path fails gracefully without panicking and keeps decoder working.
    let mut eng = EnglishEngine::new(
        EnglishPaths {
            dictionary: en_dict_path(),
            model: "/nonexistent/path/to/missing.sblm".into(),
            ..EnglishPaths::default()
        },
        None,
    );
    // Move engine across a thread boundary (verifies Send at runtime too) and exercise trim().
    let committed = thread::spawn(move || {
        for ch in "teh ".chars() {
            eng.key(&Key::press(char_sym(ch), 0));
            eng.settle();
        }
        eng.trim();
        eng.take_commit()
    })
    .join()
    .expect("thread join");
    assert_eq!(committed, "the ");

    // Also exercise trim() on a live loaded EnglishLm without deadlock or panic.
    let _g = lock_lm();
    let mut f = EnglishFixture::new("trim_live", true);
    f.load_model();
    f.en().trim();
    f.type_str("Becuase ");
    assert_eq!(f.en().take_commit(), "Because ");

    // Negative KeyRect width/height must not panic in ProximityMap::build_taps.
    let mut prox = ProximityMap::new();
    prox.set_layout(&sebtype_core::Layout {
        width: 1080,
        height: 640,
        keys: vec![
            sebtype_core::KeyRect {
                code: b'a' as u32,
                x: 100,
                y: 100,
                width: -50,
                height: -40,
            },
            sebtype_core::KeyRect {
                code: b' ' as u32,
                x: 300,
                y: 480,
                width: -200,
                height: -80,
            },
        ],
    });
    let taps = prox.build_taps(&[b'a' as u32], &[90], &[90]);
    assert_eq!(taps.len(), 1);
}

#[test]
fn revert_autocorrect_preserves_prior_word_count_and_ngrams() {
    let dir = TempDir::new("revert_preserves_history");
    let now = sebtype_core::storage::now_unix_sec();
    {
        let mut store = EnHistoryStore::new();
        assert!(store.open(dir.str_path()));
        let mut ctx_a = NgramContext::default();
        ctx_a.prev[0] = "hello".into();
        ctx_a.count = 1;
        let mut ctx_b = NgramContext::default();
        ctx_b.prev[0] = "dear".into();
        ctx_b.count = 1;
        // Pre-learn "the" with count=3 in ctx_a ("hello") and count=1 in ctx_b ("dear").
        for _ in 0..3 {
            store.learn(&ctx_a, "the", true, now, false);
        }
        store.learn(&ctx_b, "the", true, now, false);
        assert!(store.save());
    }

    // Type "hello teh " (autocorrects "teh" -> "the") and press Backspace to revert.
    let mut eng = EnglishEngine::new(
        EnglishPaths {
            dictionary: en_dict_path(),
            user_dir: dir.str_path().to_owned(),
            ..EnglishPaths::default()
        },
        None,
    );
    eng.set_context("hello ", "", false);
    for ch in "teh ".chars() {
        eng.key(&Key::press(char_sym(ch), 0));
        eng.settle();
    }
    assert_eq!(eng.take_commit(), "the ");
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    eng.save();

    // Reload saved history and verify prior counts/n-grams in BOTH contexts are intact
    // (3 commits after "hello" + 1 commit after "dear" = unigram count 4).
    let tsv = fs::read_to_string(dir.path().join("en_history.tsv")).expect("read en_history.tsv");
    assert!(
        tsv.lines().any(|l| l.starts_with("W\tthe\t4\t1\t")),
        "expected prior count 4 for 'the', got:\n{tsv}"
    );
    assert!(
        tsv.lines().any(|l| l.starts_with("B\thello\t\tthe\t3\t")),
        "expected prior bigram count 3 for 'hello -> the', got:\n{tsv}"
    );
    assert!(
        tsv.lines().any(|l| l.starts_with("B\tdear\t\tthe\t1\t")),
        "expected unrelated bigram count 1 for 'dear -> the', got:\n{tsv}"
    );

    // Also verify learn_with_undo / rollback_learn restores superseded plain-case word & n-grams.
    let mut sup_store = EnHistoryStore::new();
    let sup_dir = TempDir::new("revert_supersede");
    assert!(sup_store.open(sup_dir.str_path()));
    let mut ctx_s = NgramContext::default();
    ctx_s.prev[0] = "use".into();
    ctx_s.count = 1;
    for _ in 0..3 {
        sup_store.learn(&ctx_s, "sebtype", true, now, false);
    }
    assert!(sup_store.has("sebtype"));
    let undo = sup_store
        .learn_with_undo(&ctx_s, "SebType", true, now + 5, true)
        .expect("undo record");
    assert!(!sup_store.has("sebtype"));
    assert!(sup_store.has("SebType"));
    sup_store.rollback_learn(undo);
    assert!(sup_store.has("sebtype"));
    assert!(!sup_store.has("SebType"));
    assert!(sup_store.save());
    let sup_tsv =
        fs::read_to_string(sup_dir.path().join("en_history.tsv")).expect("read sup en_history.tsv");
    assert!(
        sup_tsv.lines().any(|l| l.starts_with("W\tsebtype\t3\t1\t")),
        "expected restored count 3 for 'sebtype', got:\n{sup_tsv}"
    );
    assert!(
        sup_tsv
            .lines()
            .any(|l| l.starts_with("B\tuse\t\tsebtype\t3\t")),
        "expected restored bigram for 'use -> sebtype', got:\n{sup_tsv}"
    );
}

#[test]
fn switching_to_english_syncs_context_without_reopening_or_stale_edit() {
    struct StubZhEngine {
        commit: String,
    }

    impl Engine for StubZhEngine {
        fn key(&mut self, k: &Key) -> bool {
            !k.release && k.sym == b' ' as u32 && !self.commit.is_empty()
        }
        fn take_commit(&mut self) -> String {
            std::mem::take(&mut self.commit)
        }
        fn preedit(&mut self) -> sebtype_core::Preedit {
            Default::default()
        }
        fn composing(&mut self) -> bool {
            false
        }
        fn flush(&mut self) {}
        fn clear(&mut self) {}
        fn page_size(&mut self) -> i32 {
            6
        }
        fn candidate_at(&mut self, _i: i32) -> Option<sebtype_core::Candidate> {
            None
        }
        fn highlighted(&mut self) -> i32 {
            -1
        }
        fn select_at(&mut self, _i: i32) {}
        fn highlight_at(&mut self, _i: i32) {}
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _on: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _on: bool) {}
    }

    let dict = en_dict_path();
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| match l {
            Lang::Chinese => Some(Box::new(StubZhEngine {
                commit: "hello".to_owned(),
            })),
            Lang::English => Some(make_english(
                EnglishPaths {
                    dictionary: dict.clone(),
                    ..EnglishPaths::default()
                },
                None,
            )),
            _ => None,
        }),
        settings,
        default_clock(),
    );

    core.set_scope("com.chat.app", true);
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    assert_eq!(core.take_commit(), "hello");
    core.set_context("hello", "", false);

    // Switching from Chinese into English must NOT cold-start English, and once started on demand
    // must NOT invoke reopen(0) or queue a stale recompose Edit.
    core.select_language(Lang::English);
    assert!(core.running(Lang::English).is_none());
    assert!(core.preedit().text().is_empty());
    assert!(core.running(Lang::English).is_some());
    assert!(core.take_edit().is_empty());

    // Subsequent empty field update flushes the untouched "hello" pending_turn (not stripped by reopen).
    core.set_context("", "", false);
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "hello"
    );

    // Explicit host set_context on English still reopens "hello" as expected.
    core.set_context("hello", "", false);
    let edit = core.take_edit();
    assert!(edit.recompose);
    assert_eq!(edit.compose_before, 5);
    assert_eq!(core.preedit().text(), "hello");
}

#[test]
fn host_surrounding_echoes_preserve_revert_focus_out_switch_and_t9_toggle() {
    // Helper simulating an editor buffer that echoes surrounding text after every commit/edit.
    let apply_and_echo = |eng: &mut dyn Engine, buf: &mut String| {
        let edit = eng.take_edit();
        let commit = eng.take_commit();
        let del = if edit.recompose {
            edit.compose_before
        } else {
            edit.delete_before
        };
        for _ in 0..del.max(0) {
            buf.pop();
        }
        buf.push_str(&commit);
        if !commit.is_empty() || !edit.is_empty() {
            eng.set_context(buf, "", false);
        }
    };

    // (a) `teh` + Space + BackSpace with host echoes must revert to `teh` (not wipe buf="").
    {
        let mut f = EnglishFixture::new("echo_a", false);
        let mut buf = String::new();
        f.en().set_context("", "", false);
        f.type_str("teh");
        assert_eq!(f.en().preedit().text(), "teh");
        f.type_str(" ");
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, "the ");

        // BackSpace reverts "the " back to active preedit "teh"; post-edit echo must NOT wipe it.
        assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, "");
        assert_eq!(f.en().preedit().text(), "teh");
        // Even a duplicate post-preedit echo while composing must preserve "teh".
        f.en().set_context(&buf, "", false);
        assert_eq!(f.en().preedit().text(), "teh");

        f.type_str(" ");
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, "teh ");
    }

    // (b) `focus_out` (unfinished + clear) and `flush` + echo must NOT re-open the committed word.
    {
        let mut f = EnglishFixture::new("echo_b_flush", false);
        let mut buf = String::from("Hi ");
        f.en().set_context(&buf, "", false);
        f.type_str("hello");
        f.en().flush();
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, "Hi hello");
        assert!(!f.en().composing());
        assert!(f.en().preedit().text().is_empty());
        assert!(f.en().take_edit().is_empty());

        // Subsequent explicit tap-to-edit cursor move still reopens "hello".
        f.en().set_context("Hi hel", "lo", false);
        let edit = f.en().take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 3);
        assert_eq!(edit.compose_after, 2);
        assert_eq!(f.en().preedit().text(), "hello");
    }
    {
        let dict = en_dict_path();
        let mut core = Core::new(
            Box::new(move |l| {
                if l != Lang::English {
                    return None;
                }
                Some(make_english(
                    EnglishPaths {
                        dictionary: dict.clone(),
                        ..EnglishPaths::default()
                    },
                    None,
                ))
            }),
            Settings {
                languages: vec![Lang::English],
                ..Settings::default()
            },
            default_clock(),
        );
        core.set_context("Hi ", "", false);
        for ch in "hello".chars() {
            core.key(&Key::press(char_sym(ch), 0));
            core.settle();
        }
        assert_eq!(core.preedit().text(), "hello");
        core.focus_out();
        assert_eq!(core.take_commit(), "hello");
        // Host echoes surrounding text after focus_out commits unfinished preedit.
        core.set_context("Hi hello", "", false);
        assert!(!core.preedit().text().contains("hello"));
        assert!(core.preedit().text().is_empty());
        assert!(core.take_edit().is_empty());

        // An unrelated word in a newly focused field still reopens cleanly.
        core.set_context("world", "", false);
        let edit = core.take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 5);
        assert_eq!(core.preedit().text(), "world");
    }

    // (c) Switching zh/wubi/ja -> en with commit_on_switch=true + echo must NOT pull raw codes into preedit.
    {
        struct StubPreeditEngine {
            buf: String,
        }
        impl Engine for StubPreeditEngine {
            fn key(&mut self, k: &Key) -> bool {
                if !k.release && (0x20..0x7f).contains(&k.sym) {
                    self.buf.push(k.sym as u8 as char);
                    return true;
                }
                false
            }
            fn take_commit(&mut self) -> String {
                String::new()
            }
            fn preedit(&mut self) -> sebtype_core::Preedit {
                if self.buf.is_empty() {
                    Default::default()
                } else {
                    sebtype_core::Preedit {
                        segments: vec![sebtype_core::Segment::new(self.buf.clone(), true, false)],
                        cursor: self.buf.len() as i32,
                    }
                }
            }
            fn composing(&mut self) -> bool {
                !self.buf.is_empty()
            }
            fn flush(&mut self) {}
            fn clear(&mut self) {
                self.buf.clear();
            }
            fn latin(&mut self) -> bool {
                false
            }
            fn set_latin(&mut self, _on: bool) {}
            fn alternate(&mut self) -> bool {
                false
            }
            fn set_alternate(&mut self, _on: bool) {}
        }

        let dict = en_dict_path();
        let mut core = Core::new(
            Box::new(move |l| match l {
                Lang::Chinese => Some(Box::new(StubPreeditEngine { buf: String::new() })),
                Lang::English => Some(make_english(
                    EnglishPaths {
                        dictionary: dict.clone(),
                        ..EnglishPaths::default()
                    },
                    None,
                )),
                _ => None,
            }),
            Settings {
                languages: vec![Lang::Chinese, Lang::English],
                commit_on_switch: true,
                ..Settings::default()
            },
            default_clock(),
        );
        core.set_context("像", "", false);
        for ch in "wq".chars() {
            assert!(core.key(&Key::press(char_sym(ch), 0)));
        }
        core.select_language(Lang::English);
        assert_eq!(core.take_commit(), "wq");
        // Host refreshes UI (starts English and syncs cached context) then echoes surrounding text.
        assert!(core.preedit().text().is_empty());
        core.set_context("像wq", "", false);
        assert!(core.preedit().text().is_empty());
        assert!(core.take_edit().is_empty());
    }

    // (d) Mid-word nine_key <-> letters switch + echo must NOT swallow the first typed digit/letter.
    {
        let mut f = EnglishFixture::new("echo_d", false);
        let mut buf = String::new();
        f.en().set_context("", "", false);

        // Letters -> NineKey mid-word
        f.type_str("hel");
        assert_eq!(f.en().preedit().text(), "hel");
        f.en().set_keys(Keys::NineKey, false);
        f.type_str("4");
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, "hel");
        assert!(
            f.en().composing() && !f.en().preedit().text().is_empty(),
            "first T9 digit after mid-word switch was swallowed on echo"
        );

        // Continue typing in NineKey ("435" -> "hel"), then switch NineKey -> Letters mid-word
        f.type_str("35");
        let t9_word = f.en().preedit().text();
        assert!(!t9_word.is_empty());
        f.en().set_keys(Keys::Letters, false);
        f.type_str("a");
        apply_and_echo(f.en(), &mut buf);
        assert_eq!(buf, format!("hel{t9_word}"));
        assert_eq!(
            f.en().preedit().text(),
            "a",
            "first letter after mid-word NineKey -> Letters switch was swallowed on echo"
        );
    }
}

#[test]
fn field_privacy_and_bigram_sanitization_block_secrets_digits_and_cjk_glue() {
    // 1. Field::Plain | Field::Number | Field::Phone suppress & clear context so nothing leaks
    //    into en_history.tsv bigrams on return to Field::Text.
    for (name, field, secret) in [
        ("plain", Field::Plain, "sklivesecret"),
        ("number", Field::Number, "4111222233334444"),
        ("phone", Field::Phone, "5558675309"),
    ] {
        let mut f = EnglishFixture::new(&format!("privacy_{name}"), false);
        f.en().set_field(field);
        f.en().set_context(&format!("{secret} "), "", false);
        f.type_str(&format!("{secret} "));
        f.en().set_field(Field::Text);
        f.type_str("hello ");
        assert_eq!(f.en().take_commit(), "hello ");
        f.en().save();

        let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
        assert!(
            !tsv.contains(secret),
            "secret {secret:?} from {field:?} leaked into en_history.tsv:\n{tsv}"
        );
    }

    // 2. Pure-digit tokens and CJK+Latin glued tokens are sanitized in ngram_context and store.rs.
    let mut f = EnglishFixture::new("bigram_sanitize", false);
    for (ctx, next_word) in [
        ("4111222233334444 ", "alpha"),
        ("5558675309 ", "beta"),
        ("4111-2222-3333-4444 ", "gamma"),
        ("foo 像像wq侧式hello ", "world"),
    ] {
        f.en().set_context(ctx, "", false);
        f.type_str(&format!("{next_word} "));
        let _ = f.en().take_commit();
    }
    f.en().save();

    let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).expect("read en_history.tsv");
    assert!(!tsv.contains("4111222233334444"), "digits leaked:\n{tsv}");
    assert!(!tsv.contains("5558675309"), "phone digits leaked:\n{tsv}");
    assert!(!tsv.contains("4444"), "hyphenated digits leaked:\n{tsv}");
    assert!(
        !tsv.contains("像像wq侧式hello"),
        "glued CJK+Latin token leaked:\n{tsv}"
    );
    assert!(
        tsv.lines().any(|l| l.starts_with("B\thello\t\tworld\t1\t")),
        "expected clean script-split bigram hello -> world, got:\n{tsv}"
    );
    assert!(
        !tsv.lines().any(|l| l.starts_with("B\thello\tfoo\tworld\t")),
        "must not form cross-CJK trigram (foo, hello) -> world:\n{tsv}"
    );

    // 3. EnHistoryStore::open drops pre-existing dirty pure-digit or CJK-glued bigram rows.
    let dir = TempDir::new("store_sanitize_load");
    let now = sebtype_core::storage::now_unix_sec();
    let dirty = format!(
        "{}W\tworld\t3\t1\t{now}\n\
         B\t4111222233334444\t\tworld\t5\t{now}\n\
         B\t像像wq侧式hello\t\tworld\t5\t{now}\n\
         B\thello\t\tworld\t2\t{now}\n",
        EnHistoryStore::HEADER
    );
    fs::write(dir.path().join("en_history.tsv"), dirty).expect("write dirty tsv");
    let mut store = EnHistoryStore::new();
    assert!(store.open(dir.str_path()));
    let mut bad_digits = NgramContext::default();
    bad_digits.prev[0] = "4111222233334444".into();
    bad_digits.count = 1;
    assert!(!store.has_context(&bad_digits));
    let mut bad_cjk = NgramContext::default();
    bad_cjk.prev[0] = "像像wq侧式hello".into();
    bad_cjk.count = 1;
    assert!(!store.has_context(&bad_cjk));
    let mut good_ctx = NgramContext::default();
    good_ctx.prev[0] = "hello".into();
    good_ctx.count = 1;
    assert!(store.has_context(&good_ctx));
}

#[test]
fn punctuation_join_ellipsis_space_collapse_double_space_revert_and_return_revert() {
    let mut f = EnglishFixture::new("punct_and_reverts", false);
    let pick_word = |f: &mut EnglishFixture, word: &str| {
        f.en().set_context("", "", false);
        f.type_str(word);
        let idx = f.index_of(word).expect("word in strip");
        f.en().select_at(idx as i32);
        assert_eq!(f.en().take_commit(), format!("{word} "));
    };

    // 1. Closing brackets join any picked word (`hello)` instead of `hello )`); quotes only join
    //    when closing an open quote, NEVER before opening quotes, contractions, or possessives.
    for ch in [')', ']', '}'] {
        pick_word(&mut f, "hello");
        assert!(f.type_str(&ch.to_string()));
        assert_eq!(
            f.en().take_edit().delete_before,
            1,
            "expected {ch:?} to delete trailing auto-space"
        );
        assert_eq!(f.en().take_commit(), format!("{ch} "), "char={ch:?}");
    }

    // Closing double quote after an opening double quote joins (`"hello` + select + `"` -> `"hello" `).
    f.en().set_context("\"", "", false);
    f.type_str("hello");
    let idx = f.index_of("hello").expect("hello");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "hello ");
    assert!(f.type_str("\""));
    assert_eq!(f.en().take_edit().delete_before, 1);
    assert_eq!(f.en().take_commit(), "\" ");

    // Opening double quote after unquoted pick preserves space (`She ` + select("said") + `"hello` -> `She said "hello`).
    f.en().set_context("She ", "", false);
    f.type_str("said");
    let idx = f.index_of("said").expect("said");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "said ");
    assert!(f.type_str("\""));
    assert_eq!(f.en().take_edit().delete_before, 0);
    assert_eq!(f.en().take_commit(), "\"");
    f.type_str("hello ");
    assert_eq!(f.en().take_commit(), "hello ");

    // Closing single quote after an opening single quote joins (`'hello` + select + `'` -> `'hello' `).
    f.en().set_context("'", "", false);
    f.type_str("hello");
    let idx = f.index_of("hello").expect("hello");
    f.en().select_at(idx as i32);
    assert_eq!(f.en().take_commit(), "hello ");
    assert!(f.type_str("'"));
    assert_eq!(f.en().take_edit().delete_before, 1);
    assert_eq!(f.en().take_commit(), "' ");

    // Leading contractions, opening single quotes, and `'s` after unquoted pick do NOT eat the space.
    for (picked, follow, expected_commit) in [
        ("tell", "'em ", "'em "),
        ("the", "'90s ", "'90s "),
        ("said", "'hello' ", "'hello' "),
        ("John", "'s ", "'s "),
    ] {
        pick_word(&mut f, picked);
        f.type_str(follow);
        assert_eq!(
            f.en().take_edit().delete_before,
            0,
            "picked={picked:?} follow={follow:?} must not delete space"
        );
        assert_eq!(
            f.en().take_commit(),
            expected_commit,
            "picked={picked:?} follow={follow:?}"
        );
    }

    // 2. `select` + `...` forms `hello... ` cleanly instead of `hello. ..`.
    {
        pick_word(&mut f, "hello");
        let mut buf = String::from("hello ");
        for _ in 0..3 {
            assert!(f.type_str("."));
            let e = f.en().take_edit();
            let c = f.en().take_commit();
            for _ in 0..e.delete_before {
                buf.pop();
            }
            buf.push_str(&c);
        }
        assert_eq!(buf, "hello... ");
    }

    // 3. Extra Space right after `select` + `joins_word` collapses (`hello, ` + Space -> `hello, `,
    //    `Dr. ` + Space -> `Dr. `).
    for (word, punct) in [("hello", ","), ("Dr", ".")] {
        pick_word(&mut f, word);
        assert!(f.type_str(punct));
        assert_eq!(f.en().take_edit().delete_before, 1);
        assert_eq!(f.en().take_commit(), format!("{punct} "));
        // Echo the post-join surrounding text, then press Space: must collapse.
        f.en().set_context(&format!("{word}{punct} "), "", false);
        assert!(f.type_str(" "));
        assert!(f.en().take_edit().is_empty());
        assert_eq!(f.en().take_commit(), "");
    }

    // 4. Stale `last_space` cleared by set_context/sync_context/clear/set_field/set_recent_context
    //    so a single Space does NOT trigger double_space_period.
    let s = Settings {
        double_space_period: true,
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);

    let assert_single_space_not_period = |f: &mut EnglishFixture, label: &str| {
        assert!(f.type_str(" "));
        assert_eq!(
            f.en().take_edit().delete_before,
            0,
            "{label}: unexpected double-space period"
        );
        assert_eq!(f.en().take_commit(), " ", "{label}");
    };

    f.type_str("ok ");
    let _ = f.en().take_commit();
    f.en().set_context("foo ", "", false);
    assert_single_space_not_period(&mut f, "after set_context");

    f.type_str("ok ");
    let _ = f.en().take_commit();
    f.en().sync_context("bar ", "", false);
    assert_single_space_not_period(&mut f, "after sync_context");

    f.type_str("ok ");
    let _ = f.en().take_commit();
    f.en().clear();
    assert_single_space_not_period(&mut f, "after clear");

    f.type_str("ok ");
    let _ = f.en().take_commit();
    f.en().set_field(Field::Text);
    assert_single_space_not_period(&mut f, "after set_field");

    let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(1000))));
    f.type_str("ok ");
    let _ = f.en().take_commit();
    f.en().set_recent_context(Some(rc), "app.fresh");
    assert_single_space_not_period(&mut f, "after set_recent_context");

    // 5. BackSpace reverts automatic `double_space_period` (". " -> " "), including across echo.
    f.en().set_context("", "", false);
    f.type_str("ok ");
    assert_eq!(f.en().take_commit(), "ok ");
    f.en().set_context("ok ", "", false); // echo after first Space
    assert!(f.type_str(" "));
    assert_eq!(f.en().take_edit().delete_before, 1);
    assert_eq!(f.en().take_commit(), ". ");
    f.en().set_context("ok. ", "", false); // echo after ". "
    assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(f.en().take_edit().delete_before, 2);
    assert_eq!(f.en().take_commit(), " ");
    // Pressing Space immediately after reverting must insert a space, not re-fire ". ".
    assert_single_space_not_period(&mut f, "after double_space_period revert");

    // 6. `Return` autocorrect records `last_correction` so BackSpace reverts it (including across echo).
    f.en().set_context("", "", false);
    f.type_str("teh");
    assert!(!f.en().key(&Key::press(keysym::RETURN, 0)));
    assert_eq!(f.en().take_commit(), "the");
    // Host may echo intermediate "the" before forwarding Return, then "the\n".
    f.en().set_context("the", "", false);
    f.en().set_context("the\n", "", false);
    assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(f.en().take_edit().delete_before, 4);
    assert_eq!(f.en().take_commit(), "teh\n");
}

#[test]
fn leading_apostrophe_contractions_single_quotes_and_t9_4663_casing() {
    let _g = lock_lm();
    for with_model in [false, true] {
        let mut f = EnglishFixture::new(&format!("lead_apos_{with_model}"), with_model);
        if with_model {
            f.load_model();
        }

        for word in ["'em", "'tis", "'twas", "'cause", "'bout", "'til", "'90s"] {
            f.en().set_context("tell ", "", false);
            f.type_keys_no_settle(word);
            let ranked = f.ready_count();
            f.en().settle();
            if with_model && word != "'90s" {
                let _ = f.ready(ranked);
            }
            assert_eq!(
                f.en().preedit().text(),
                word,
                "with_model={with_model} word={word:?}"
            );
            assert_eq!(
                f.en().highlighted(),
                -1,
                "with_model={with_model} word={word:?} list={:?}",
                f.list()
            );
            f.type_str(" ");
            assert_eq!(
                f.en().take_commit(),
                format!("{word} "),
                "with_model={with_model} word={word:?}"
            );
        }

        // Single-quoted words like `'hello'` stay intact and are not learned with quotes.
        for _ in 0..3 {
            f.en().set_context("He said ", "", false);
            f.type_keys_no_settle("'hello'");
            let ranked = f.ready_count();
            f.en().settle();
            if with_model {
                let _ = f.ready(ranked);
            }
            assert_eq!(f.en().preedit().text(), "'hello'");
            f.type_str(" ");
            assert_eq!(f.en().take_commit(), "'hello' ");
        }
        f.en().save();
        let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
        assert!(
            !tsv.contains("'hello'"),
            "single-quoted word must not be learned into en_history.tsv:\n{tsv}"
        );
    }

    // T9 `4663` (`good`) + `'` preserves lowercase casing instead of flipping to `Good'`.
    for with_model in [false, true] {
        let mut f = EnglishFixture::new(&format!("t9_4663_{with_model}"), with_model);
        f.en().set_keys(Keys::NineKey, false);
        if with_model {
            f.type_str("4");
            f.en().key(&Key::press(keysym::BACK_SPACE, 0));
            assert!(f.ready(0));
        }

        f.en().set_context("It is ", "", false);
        f.type_str("4663");
        assert_eq!(f.en().preedit().text(), "good");
        let before = f.ready_count();
        f.type_str("'");
        if with_model {
            assert!(f.ready(before));
        }
        let preedit = f.en().preedit().text();
        let shown = f.list();
        assert!(
            !preedit.starts_with('G') && !preedit.starts_with('H'),
            "with_model={with_model} unexpected uppercase flip: preedit={preedit:?} shown={shown:?}"
        );
        assert!(
            shown.iter().any(|w| w == "good's"),
            "with_model={with_model} expected lowercase good's in {shown:?}"
        );
        assert!(
            !shown.iter().any(|w| w == "Good's"),
            "with_model={with_model} unexpected title-case Good's in {shown:?}"
        );
        f.en().clear();
    }

    // T9 proper nouns must keep TitleCase capitalization (not regressed to lowercase).
    {
        let mut f = EnglishFixture::new("t9_proper_nouns", false);
        f.en().set_keys(Keys::NineKey, false);
        for (digits, expected) in [
            ("5646", "John"),
            ("3645263", "England"),
            ("2637422", "America"),
            ("639426", "Mexico"),
            ("5646'7", "John's"),
        ] {
            f.en().set_context("in ", "", false);
            f.type_str(digits);
            assert_eq!(
                f.list().first().map(String::as_str),
                Some(expected),
                "digits={digits:?} list={:?}",
                f.list()
            );
            f.en().clear();
        }
    }
}

#[test]
fn round1_review_bos_reload_echo_edge_cases_quotes_and_plain_email() {
    // 1. BOS_KEY (`\x01`) sentence-start predictions survive save + reload.
    {
        let mut f = EnglishFixture::new("bos_persist", false);
        for _ in 0..4 {
            f.en().set_context("", "", false);
            f.type_str("hello");
            let idx = f.index_of("hello").expect("hello");
            f.en().select_at(idx as i32);
            assert_eq!(f.en().take_commit(), "hello ");
        }
        f.en().save();

        // Reload fresh engine from the same user_dir and verify BOS prediction survives.
        f.start(String::new(), Duration::ZERO);
        f.en().set_context("", "", false);
        assert!(
            f.lists("hello"),
            "BOS sentence-start prediction lost after save+reload: {:?}",
            f.list()
        );
    }

    // 2. Truncated host surrounding-text echo (>260 chars -> 64-byte tail) preserves undo/pick state
    //    and does not reopen committed words.
    {
        let mut f = EnglishFixture::new("echo_truncated", false);
        let prefix = "The quick brown fox jumps over the lazy dog. ".repeat(7); // 315 bytes
        assert!(prefix.len() > 260);
        f.en().set_context(&prefix, "", false);
        f.type_str("teh ");
        assert_eq!(f.en().take_commit(), "the ");
        let full = format!("{prefix}the ");
        let truncated_tail = &full[full.len() - 64..];
        // Truncated echo + duplicate truncated echo must both preserve BackSpace revert!
        f.en().set_context(truncated_tail, "", false);
        f.en().set_context(truncated_tail, "", false);
        assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
        assert_eq!(f.en().take_edit().delete_before, 4);
        assert_eq!(f.en().preedit().text(), "teh");

        // Flush + truncated echo must NOT reopen.
        f.en().flush();
        assert_eq!(f.en().take_commit(), "teh");
        let full_flushed = format!("{prefix}teh");
        let truncated_flushed = &full_flushed[full_flushed.len() - 64..];
        f.en().set_context(truncated_flushed, "", false);
        f.en().set_context(truncated_flushed, "", false);
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
    }

    // 3. Duplicate identical host echoes preserve BackSpace undo AND NoReopen, while bounded
    //    suppression still allows a subsequent tap at a word end to reopen it.
    {
        let mut f = EnglishFixture::new("echo_duplicate", false);
        f.en().set_context("", "", false);
        f.type_str("teh ");
        assert_eq!(f.en().take_commit(), "the ");
        f.en().set_context("the ", "", false);
        f.en().set_context("the ", "", false); // 2nd identical echo
        f.en().set_context("the ", "", false); // 3rd identical echo (no word adjacent to cursor)
        assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
        assert_eq!(f.en().take_edit().delete_before, 4);
        assert_eq!(f.en().preedit().text(), "teh");

        // NoReopen survives a 2nd identical echo after sync_context, then disarms for a later tap.
        f.en().sync_context("像wq", "", false);
        f.en().set_context("像wq", "", false);
        f.en().set_context("像wq", "", false);
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
        // 3rd set_context is a genuine user tap at the end of "wq": reopens it.
        f.en().set_context("像wq", "", false);
        let edit = f.en().take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 2);
        assert_eq!(f.en().preedit().text(), "wq");

        // Flush on "hello" (NoReopen without take_commit): 2 echoes suppressed, 3rd tap reopens.
        f.en().set_context("", "", false);
        f.type_str("hello");
        f.en().flush();
        f.en().set_context("hello", "", false);
        f.en().set_context("hello", "", false);
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
        f.en().set_context("hello", "", false);
        let edit = f.en().take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 5);
        assert_eq!(f.en().preedit().text(), "hello");
        let _ = f.en().take_commit();
        f.en().clear();

        // Flush + take_commit (Mutation with word adjacent to cursor, no trailing space):
        // 2 echoes suppressed, 3rd tap reopens "hello".
        f.en().set_context("", "", false);
        f.type_str("hello");
        f.en().flush();
        assert_eq!(f.en().take_commit(), "hello");
        f.en().set_context("hello", "", false);
        f.en().set_context("hello", "", false);
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
        f.en().set_context("hello", "", false);
        let edit = f.en().take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 5);
        assert_eq!(f.en().preedit().text(), "hello");
    }

    // 4. Passthrough symbol/digit after composing word (`hello(`): intermediate echo `hello`
    //    must NOT reopen `hello`.
    {
        let mut f = EnglishFixture::new("echo_passthrough_sym", false);
        f.en().set_context("", "", false);
        f.type_str("hello");
        assert!(!f.type_str("("));
        assert_eq!(f.en().take_commit(), "hello");
        f.en().set_context("hello", "", false); // intermediate echo before '(' lands
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
        f.en().set_context("hello(", "", false); // final echo after '(' lands
        assert!(!f.en().composing());
        assert!(f.en().take_edit().is_empty());
    }

    // 5. BackSpace-to-empty clears stale Mutation so tapping an earlier word still reopens it.
    {
        let mut f = EnglishFixture::new("bs_empty_reopen", false);
        f.en().set_context("", "", false);
        f.type_str("hel");
        f.en().set_keys(Keys::NineKey, false);
        f.type_str("4");
        assert_eq!(f.en().take_commit(), "hel");
        f.en().set_context("hel", "", false); // echo preserves '4'
        assert!(f.en().composing());
        // Switch back to letters via BackSpace-to-empty, then tap on "hel" to reopen.
        f.en().set_keys(Keys::Letters, false);
        assert!(f.en().key(&Key::press(keysym::BACK_SPACE, 0)));
        assert!(!f.en().composing());
        f.en().set_context("hel", "", false);
        let edit = f.en().take_edit();
        assert!(edit.recompose);
        assert_eq!(edit.compose_before, 3);
        assert_eq!(f.en().preedit().text(), "hel");
    }

    // 6. Trailing-apostrophe guard is consistent across candidates(), highlighted(), and Space.
    {
        let mut f = EnglishFixture::new("trailing_apos_guard", false);
        f.en().set_context("the ", "", false);
        f.type_str("hello'");
        let list = f.list();
        assert_eq!(list.first().map(String::as_str), Some("hello'"));
        assert_eq!(f.en().highlighted(), -1);
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "hello' ");
    }

    // 7. Single-quoted words are excluded from bigram/trigram context (both live & on TSV load),
    //    while valid contractions ('em, 'cause, '90s) and possessives (parents') are kept.
    {
        let mut f = EnglishFixture::new("quoted_bigram_exclude", false);
        for (ctx, next_word) in [
            ("He said 'hello' ", "there"),
            ("He said 'hello' there ", "again"),
            ("tell 'em ", "now"),
            ("the '90s ", "rocked"),
            ("the parents' ", "house"),
        ] {
            f.en().set_context(ctx, "", false);
            f.type_str(&format!("{next_word} "));
            let _ = f.en().take_commit();
        }
        f.en().save();
        let tsv =
            fs::read_to_string(f.dir.path().join("en_history.tsv")).expect("read en_history.tsv");
        assert!(
            !tsv.contains("'hello'"),
            "quoted word leaked into bigram/trigram context:\n{tsv}"
        );
        assert!(
            tsv.lines().any(|l| l.starts_with("B\t'em\t\tnow\t1\t")),
            "valid contraction 'em missing:\n{tsv}"
        );
        assert!(
            tsv.lines().any(|l| l.starts_with("B\t'90s\t\trocked\t1\t")),
            "valid contraction '90s missing:\n{tsv}"
        );
        assert!(
            tsv.lines()
                .any(|l| l.starts_with("B\tparents'\t\thouse\t1\t")),
            "valid possessive parents' missing:\n{tsv}"
        );

        // Also verify TSV loader drops pre-existing quoted predecessor keys.
        let dir = TempDir::new("quoted_tsv_load");
        let now = sebtype_core::storage::now_unix_sec();
        let dirty = format!(
            "{}W\tthere\t3\t1\t{now}\n\
             B\t'hello'\t\tthere\t5\t{now}\n\
             B\t'em\t\tthere\t2\t{now}\n",
            EnHistoryStore::HEADER
        );
        fs::write(dir.path().join("en_history.tsv"), dirty).expect("write dirty tsv");
        let mut store = EnHistoryStore::new();
        assert!(store.open(dir.str_path()));
        let mut quoted_ctx = NgramContext::default();
        quoted_ctx.prev[0] = "'hello'".into();
        quoted_ctx.count = 1;
        assert!(!store.has_context(&quoted_ctx));
        let mut contr_ctx = NgramContext::default();
        contr_ctx.prev[0] = "'em".into();
        contr_ctx.count = 1;
        assert!(store.has_context(&contr_ctx));
    }

    // 8. Field::Plain retains isolated `@` domain token across host surrounding-text echoes,
    //    clears on Return/Tab/Space and field switches, and never leaks to Field::Text/en_history.tsv.
    {
        let mut f = EnglishFixture::new("plain_email_echo", false);
        f.en().set_field(Field::Plain);
        assert!(!f.type_str("a@ou"));
        f.en().set_context("a@ou", "", false); // host echo preserves domain suggestions
        assert_eq!(f.list().first().map(String::as_str), Some("outlook.com"));

        // Return and Tab clear the Plain email token.
        assert!(!f.en().key(&Key::press(keysym::RETURN, 0)));
        assert!(f.list().is_empty());

        assert!(!f.type_str("b@gm"));
        assert_eq!(f.list().first().map(String::as_str), Some("gmail.com"));
        assert!(!f.en().key(&Key::press(keysym::TAB, 0)));
        assert!(f.list().is_empty());

        // Non-`@` token is suppressed and returning to Field::Text never leaks `@` or secret token.
        f.en().set_context("secret_plain_token", "", false);
        assert!(f.list().is_empty());
        assert!(!f.type_str("user@ou"));
        f.en().set_field(Field::Text);
        f.type_str("hello ");
        assert_eq!(f.en().take_commit(), "hello ");
        f.en().save();
        let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
        assert!(!tsv.contains("secret_plain_token"), "{tsv}");
        assert!(!tsv.contains("user@ou"), "{tsv}");
        assert!(!tsv.contains("@ou"), "{tsv}");
    }
}

#[test]
fn tech_punctuation_restraint_dot_abbreviations_and_email_continuation() {
    let _g = lock_lm();
    for with_model in [false, true] {
        let mut f = EnglishFixture::new(&format!("tech_restraint_{with_model}"), with_model);
        if with_model {
            f.load_model();
        }

        // 1. Technical/code delimiters before a word suppress autocorrect (`foo_teh` -> `foo_teh`).
        for (ctx, expects_lm) in [
            ("foo.", true),
            ("foo/", true),
            ("foo:", true),
            ("foo1", true),
            ("foo_", true),
            ("foo-", true),
            ("foo\\", true),
            ("foo=", true),
            ("foo+", true),
            ("foo@", false), // email domain mode skips LM ranking
            ("@", true),     // @mention / decorator uses LM with tech restraint
            ("foo$", true),
            ("foo<", true),
            ("foo>", true),
            ("foo~", true),
            ("foo`", true),
            ("foo#", true),
            ("foo|", true),
            ("foo&", true),
            ("foo%", true),
        ] {
            f.en().set_context(ctx, "", false);
            f.type_keys_no_settle("teh");
            let ranked = f.ready_count();
            f.en().settle();
            if with_model && expects_lm {
                assert!(f.ready(ranked), "ctx={ctx:?}");
            }
            assert_eq!(
                f.en().highlighted(),
                -1,
                "with_model={with_model} ctx={ctx:?} list={:?}",
                f.list()
            );
            f.type_str(" ");
            assert_eq!(
                f.en().take_commit(),
                "teh ",
                "with_model={with_model} ctx={ctx:?}"
            );
        }

        // Prose parentheses and sentence-ending period on typos still autocorrect.
        f.en().set_context("(", "", false);
        f.type_keys_no_settle("teh");
        let ranked = f.ready_count();
        f.en().settle();
        if with_model {
            assert!(f.ready(ranked));
        }
        f.type_str(")");
        assert_eq!(
            f.en().take_commit(),
            "the)",
            "with_model={with_model} (teh) -> (the)"
        );

        f.en().set_context("", "", false);
        f.type_keys_no_settle("teh");
        let ranked = f.ready_count();
        f.en().settle();
        if with_model {
            assert!(f.ready(ranked));
        }
        f.type_str(".");
        assert_eq!(
            f.en().take_commit(),
            "the.",
            "with_model={with_model} teh. -> the."
        );

        // 2. Dot-abbreviations (`i.e.`, `e.g.`, `Ph.D.`) stay intact.
        for (ctx, abbrev) in [
            ("use ", "i.e."),
            ("", "e.g."),
            ("use ", "e.g."),
            ("earned a ", "Ph.D."),
            ("", "Ph.D."),
        ] {
            f.en().set_context(ctx, "", false);
            let mut out = String::new();
            for ch in abbrev.chars() {
                if ch == '.' {
                    f.type_str(".");
                } else {
                    f.type_keys_no_settle(&ch.to_string());
                    let ranked = f.ready_count();
                    f.en().settle();
                    if with_model {
                        let _ = f.ready(ranked);
                    }
                }
                out.push_str(&f.en().take_commit());
            }
            assert_eq!(
                out, abbrev,
                "with_model={with_model} ctx={ctx:?} abbrev={abbrev:?}"
            );
        }

        // 3. Email domain continuation after `.` (`dev@gmail.c`): never autocorrects, offers
        //    `gmail.com`, and selecting completes only the remaining suffix `"com"`.
        f.en().set_context("", "", false);
        let mut buf = String::new();
        for ch in "dev@gmail.c".chars() {
            let taken = f.en().key(&Key::press(char_sym(ch), 0));
            f.en().settle();
            let c = f.en().take_commit();
            buf.push_str(&c);
            if !taken {
                buf.push(ch);
            }
        }
        assert_eq!(buf, "dev@gmail.");
        assert_eq!(f.en().preedit().text(), "c");
        assert_eq!(f.list(), vec!["gmail.com"]);
        assert_eq!(f.en().highlighted(), -1);
        f.en().select_at(0);
        assert_eq!(f.en().take_edit().delete_before, 0);
        let completion = f.en().take_commit();
        buf.push_str(&completion);
        assert_eq!(buf, "dev@gmail.com", "with_model={with_model}");

        // Pressing Space on `dev@gmail.c` commits `"c "` without autocorrection.
        f.en().set_context("dev@gmail.", "", false);
        f.type_str("c");
        assert_eq!(f.list(), vec!["gmail.com"]);
        assert_eq!(f.en().highlighted(), -1);
        f.type_str(" ");
        assert_eq!(f.en().take_commit(), "c ", "with_model={with_model}");

        // 4. Punctuation-prefixed `@mention`s in Field::Text (`(@g`, `"@g`, `[@g`) do NOT enter
        //    email-domain mode, while `(dev@gmail.c` still offers email domains.
        for mention_ctx in ["(@", "\"@", "[@"] {
            f.en().set_context(mention_ctx, "", false);
            f.type_keys_no_settle("g");
            let ranked = f.ready_count();
            f.en().settle();
            if with_model {
                assert!(f.ready(ranked), "mention_ctx={mention_ctx:?}");
            }
            assert!(
                !f.list().iter().any(|w| w == "gmail.com"),
                "with_model={with_model} mention_ctx={mention_ctx:?} unexpectedly entered email mode: {:?}",
                f.list()
            );
            assert_eq!(f.en().highlighted(), -1);
            f.type_str(" ");
            assert_eq!(f.en().take_commit(), "g ");
        }
        f.en().set_context("(dev@gmail.", "", false);
        f.type_str("c");
        assert_eq!(f.list(), vec!["gmail.com"]);
    }
}

#[test]
fn round1_review_tech_session_single_lower_honorifics_apostrophe_mentions_and_latex() {
    let _g = lock_lm();

    // 1. Technical tokens (`foo_teh`, `foo-teh`, `@teh`) committed via Core / RecentContext must
    //    NOT poison SessionCache so subsequent standalone prose `teh` still corrects to `the`.
    {
        let dir = TempDir::new("round1_tech_session");
        let user_dir = dir.path().to_string_lossy().into_owned();
        let dict = en_dict_path();
        let settings = Settings {
            languages: vec![Lang::English],
            ..Settings::default()
        };
        let mut core = Core::new(
            Box::new(move |l| {
                if l != Lang::English {
                    return None;
                }
                Some(make_english(
                    EnglishPaths {
                        dictionary: dict.clone(),
                        user_dir: user_dir.clone(),
                        ..EnglishPaths::default()
                    },
                    None,
                ))
            }),
            settings,
            default_clock(),
        );
        core.focus_app("app.code", false);
        core.set_scope("app.code", true);
        assert_eq!(core.active_scope(), "app.code");
        let type_through_core = |core: &mut Core, s: &str| -> String {
            let mut out = String::new();
            for ch in s.chars() {
                let taken = core.key(&Key::press(char_sym(ch), 0));
                core.settle();
                out.push_str(&core.take_commit());
                if !taken {
                    out.push(ch);
                }
            }
            out
        };
        assert_eq!(type_through_core(&mut core, "foo_teh "), "foo_teh ");
        assert_eq!(type_through_core(&mut core, "foo-teh "), "foo-teh ");
        assert_eq!(type_through_core(&mut core, "@teh "), "@teh ");
        // Confirm Core actually recorded `"teh"` into RecentContext (proving the engine guard
        // is what prevents SessionCache shielding, not an inactive scope).
        assert!(
            core.recent_context()
                .matching_entries("app.code", "teh", 8, Some(Lang::English))
                .iter()
                .any(|m| m.text == "teh"),
            "expected Core to record technical `teh` into RecentContext"
        );

        // Same turn: standalone `teh ` still autocorrects to `the `.
        assert_eq!(type_through_core(&mut core, "teh "), "the ");

        // New turn in the same app scope (flushed into RecentContext turns): still corrects.
        let _ = core.key(&Key::press(keysym::RETURN, 0));
        let _ = core.take_commit();
        core.set_context("", "", false);
        assert_eq!(type_through_core(&mut core, "foo_teh "), "foo_teh ");
        let _ = core.key(&Key::press(keysym::RETURN, 0));
        let _ = core.take_commit();
        core.set_context("", "", false);
        assert_eq!(type_through_core(&mut core, "teh "), "the ");

        // Case-sensitive suppression: committing technical lowercase `foo_qxz ` must NOT suppress
        // a genuinely committed standalone case variant `Qxz ` from SessionCache prefix recall.
        let _ = core.key(&Key::press(keysym::RETURN, 0));
        let _ = core.take_commit();
        core.set_context("", "", false);
        assert_eq!(type_through_core(&mut core, "foo_qxz "), "foo_qxz ");
        assert_eq!(type_through_core(&mut core, "Qxz "), "Qxz ");
        // New turn: typing prefix `qx` still recalls `Qxz` from SessionCache despite `foo_qxz`.
        let _ = core.key(&Key::press(keysym::RETURN, 0));
        let _ = core.take_commit();
        core.set_context("", "", false);
        for ch in "qx".chars() {
            let _ = core.key(&Key::press(char_sym(ch), 0));
            core.settle();
        }
        let cands = core.candidates(30);
        assert!(
            cands.iter().any(|c| c.text == "Qxz"),
            "standalone Qxz wrongly suppressed by technical foo_qxz: {cands:?}"
        );
        core.clear();

        // Likewise, after technical `foo_teh `, a genuinely committed standalone `Teh` still
        // shields `Teh` in SessionCache (stays `Teh `, not `The `), while `foo_teh` alone never
        // shielded lowercase `teh ` above.
        core.recent_context()
            .record_commit("app.code", "Teh", "teh", Lang::English);
        core.set_context("", "", false);
        assert_eq!(type_through_core(&mut core, "Teh "), "Teh ");
    }

    let mut f = EnglishFixture::new("round1_review_fixes", true);
    f.load_model();
    let commit_ranked = |f: &mut EnglishFixture, ctx: &str, typed: &str| -> String {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {ctx:?} + {typed:?}");
        f.type_str(" ");
        f.en().take_commit()
    };

    // 2. Single-letter-prefix arbitrary mixed-case typos (`wRold`, `hEllp`, `tHier`) must NOT
    //    hijack later spellings (`wrold` -> `world`, `hellp` -> `help`, `thier` -> `their`),
    //    while known dictionary camelCase and multi-char first-hump camelCase stay preserved.
    for word in [
        "iPhone",
        "iOS",
        "iPad",
        "eBay",
        "gRPC",
        "TypeScript",
        "JavaScript",
        "GitHub",
        "macOS",
        "PyTorch",
    ] {
        assert_eq!(
            commit_ranked(&mut f, "using ", word),
            format!("{word} "),
            "camelCase word={word:?}"
        );
    }

    let rc = Arc::new(RecentContext::new(Arc::new(|| {
        TimePoint::from_secs(20_000)
    })));
    for poison in ["wRold", "hEllp", "tHier"] {
        rc.record_commit(
            "app.chat",
            poison,
            &poison.to_ascii_lowercase(),
            Lang::English,
        );
    }
    f.en().set_recent_context(Some(Arc::clone(&rc)), "app.chat");
    assert_eq!(commit_ranked(&mut f, "", "wrold"), "world ");
    assert_eq!(commit_ranked(&mut f, "", "hellp"), "hello ");
    assert_eq!(commit_ranked(&mut f, "", "thier"), "their ");

    let mut s = Settings {
        autocorrect: false,
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);
    for _ in 0..3 {
        let _ = commit_ranked(&mut f, "", "wRold");
        let _ = commit_ranked(&mut f, "", "hEllp");
        let _ = commit_ranked(&mut f, "", "tHier");
    }
    s.autocorrect = true;
    f.en().apply_settings(&s, true);
    f.en().save();
    let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
    for poison in ["wRold", "hEllp", "tHier"] {
        assert!(
            !tsv.contains(poison),
            "single-lower OOV typo {poison:?} poisoned en_history.tsv:\n{tsv}"
        );
    }
    assert_eq!(commit_ranked(&mut f, "", "wrold"), "world ");
    assert_eq!(commit_ranked(&mut f, "", "hellp"), "hello ");
    assert_eq!(commit_ranked(&mut f, "", "thier"), "their ");

    // 3. Honorific auto-capitalization (`mr.` -> `Mr.`, `dr.` -> `Dr.`, `mrs.` -> `Mrs.`) is
    //    preserved while `Ph.D.`, `i.e.`, `e.g.`, `U.S.` stay intact.
    for (ctx, typed, expected) in [
        ("I met ", "mr", "Mr."),
        ("I met ", "dr", "Dr."),
        ("I met ", "mrs", "Mrs."),
    ] {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "honorific {typed:?}");
        f.type_str(".");
        assert_eq!(
            f.en().take_commit(),
            expected,
            "ctx={ctx:?} typed={typed:?}."
        );
    }
    for (ctx, abbrev) in [
        ("earned a ", "Ph.D."),
        ("use ", "i.e."),
        ("use ", "e.g."),
        ("in the ", "U.S."),
    ] {
        f.en().set_context(ctx, "", false);
        let mut out = String::new();
        for ch in abbrev.chars() {
            if ch == '.' {
                f.type_str(".");
            } else {
                f.type_keys_no_settle(&ch.to_string());
                let ranked = f.ready_count();
                f.en().settle();
                let _ = f.ready(ranked);
            }
            out.push_str(&f.en().take_commit());
        }
        assert_eq!(out, abbrev, "ctx={ctx:?} abbrev={abbrev:?}");
    }

    // 4. OOV apostrophe-capitalized names (`O'Kowalski`, `D'Angelo`, `L'Oreal`, `d'Artagnan`)
    //    are preserved, cached in SessionCache, and learned in EnHistoryStore, while typo
    //    contractions (`don'T`, `can'T`, `i'M`, `o'BaC`) remain blocked.
    for name in ["O'Kowalski", "D'Angelo", "L'Oreal", "d'Artagnan"] {
        assert_eq!(
            commit_ranked(&mut f, "", name),
            format!("{name} "),
            "sentence-start apostrophe name={name:?}"
        );
        rc.record_commit("app.chat", name, &name.to_ascii_lowercase(), Lang::English);
        assert_eq!(
            commit_ranked(&mut f, "met ", &name.to_ascii_lowercase()),
            format!("{name} "),
            "SessionCache recall for {name:?}"
        );
        for _ in 0..2 {
            assert_eq!(commit_ranked(&mut f, "met ", name), format!("{name} "));
        }
    }
    for bad in ["don'T", "can'T", "i'M", "o'BaC"] {
        rc.record_commit("app.chat", bad, &bad.to_ascii_lowercase(), Lang::English);
    }
    let mut s2 = Settings {
        autocorrect: false,
        ..Settings::default()
    };
    f.en().apply_settings(&s2, true);
    for bad in ["don'T", "can'T", "i'M", "o'BaC"] {
        for _ in 0..3 {
            let _ = commit_ranked(&mut f, "I ", bad);
        }
    }
    s2.autocorrect = true;
    f.en().apply_settings(&s2, true);
    f.en().save();
    let tsv2 = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
    for name in ["O'Kowalski", "D'Angelo", "L'Oreal", "d'Artagnan"] {
        assert!(
            tsv2.contains(name),
            "apostrophe name {name:?} missing from en_history.tsv:\n{tsv2}"
        );
    }
    for bad in ["don'T", "can'T", "i'M", "o'BaC"] {
        assert!(
            !tsv2.contains(bad),
            "typo contraction {bad:?} poisoned en_history.tsv:\n{tsv2}"
        );
    }
    assert_eq!(commit_ranked(&mut f, "I ", "don'T"), "don't ");
    assert_eq!(commit_ranked(&mut f, "I ", "can'T"), "can't ");

    // 6. `LaTeX`, `TeX`, `BibTeX` stay preserved at sentence start and mid-sentence.
    for tex in ["LaTeX", "TeX", "BibTeX"] {
        for ctx in ["", "using "] {
            assert_eq!(
                commit_ranked(&mut f, ctx, tex),
                format!("{tex} "),
                "ctx={ctx:?} tex={tex:?}"
            );
        }
    }
}

#[test]
fn casing_preservation_acronyms_oov_and_mixed_case_session_poisoning_guard() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("casing_and_acronyms", true);
    f.load_model();

    let commit_ranked = |f: &mut EnglishFixture, ctx: &str, typed: &str| -> String {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {ctx:?} + {typed:?}");
        f.type_str(" ");
        f.en().take_commit()
    };

    // 1. Intentional camelCase/PascalCase preserved even when lowercase exists in en_US.dict.
    for word in ["TypeScript", "JavaScript", "GitHub", "macOS", "iPhone"] {
        for ctx in ["", "using "] {
            assert_eq!(
                commit_ranked(&mut f, ctx, word),
                format!("{word} "),
                "camelCase ctx={ctx:?} word={word:?}"
            );
        }
    }

    // 2. ALL-CAPS acronyms preserved standalone and in prose (not corrupted to IS/CUP/PRO/YOU).
    for acronym in [
        "OS", "PTO", "GPU", "CPU", "LLM", "SQL", "API", "SDK", "CLI", "GUI",
    ] {
        for ctx in ["", "the ", "using "] {
            assert_eq!(
                commit_ranked(&mut f, ctx, acronym),
                format!("{acronym} "),
                "acronym ctx={ctx:?} acronym={acronym:?}"
            );
        }
    }

    // 3. Technical / modern OOV words preserved without false autocorrection.
    for oov in ["fomo", "yeet", "constexpr", "typedef", "Anthropic", "LLMs"] {
        assert_eq!(
            commit_ranked(&mut f, "", oov),
            format!("{oov} "),
            "oov={oov:?}"
        );
    }

    // 4. Arbitrary mixed-case typos (`TeH`, `HeLo`, `WrOlD`) autocorrect and NEVER poison
    //    RecentContext or EnHistoryStore even if forced/reverted into session memory.
    for (typo, expected) in [("TeH", "The "), ("HeLo", "Hello "), ("WrOlD", "World ")] {
        assert_eq!(
            commit_ranked(&mut f, "", typo),
            expected,
            "mixed-case typo={typo:?}"
        );
    }

    let rc = Arc::new(RecentContext::new(Arc::new(|| {
        TimePoint::from_secs(10_000)
    })));
    for poison in ["TeH", "HeLo", "WrOlD"] {
        rc.record_commit(
            "app.chat",
            poison,
            &poison.to_ascii_lowercase(),
            Lang::English,
        );
    }
    f.en().set_recent_context(Some(Arc::clone(&rc)), "app.chat");
    assert_eq!(commit_ranked(&mut f, "", "Teh"), "The ");
    assert_eq!(commit_ranked(&mut f, "", "Helo"), "Hello ");
    assert_eq!(commit_ranked(&mut f, "", "Wrold"), "World ");

    // Even if committed with autocorrect disabled, arbitrary mixed-case words must not be learned
    // into persistent EnHistoryStore.
    let mut s = Settings {
        autocorrect: false,
        ..Settings::default()
    };
    f.en().apply_settings(&s, true);
    for _ in 0..3 {
        let _ = commit_ranked(&mut f, "", "TeH");
        let _ = commit_ranked(&mut f, "", "HeLo");
        let _ = commit_ranked(&mut f, "", "WrOlD");
    }
    s.autocorrect = true;
    f.en().apply_settings(&s, true);
    f.en().save();
    let tsv = fs::read_to_string(f.dir.path().join("en_history.tsv")).unwrap_or_default();
    for poison in ["TeH", "HeLo", "WrOlD"] {
        assert!(
            !tsv.contains(poison),
            "arbitrary mixed-case {poison:?} poisoned en_history.tsv:\n{tsv}"
        );
    }
    assert_eq!(commit_ranked(&mut f, "", "Teh"), "The ");
    assert_eq!(commit_ranked(&mut f, "", "Helo"), "Hello ");
}

#[test]
fn space_split_word2_filters_rare_short_capped_and_stray_single_letters() {
    let mut prox = ProximityMap::new();
    prox.set_layout(&sebtype_english::default_layout());

    // 1. Exact boundary checks on MemoryTrie for Word 2's MIN_SPLIT_FREQ (64),
    //    short-capped (< 4 chars, capitalized -> requires >= 128), and single-letter rules.
    let mut trie = sebtype_english::MemoryTrie::new();
    let put = |trie: &mut sebtype_english::MemoryTrie, word: &str, freq: u8| {
        let cps = sebtype_english::utf8_decode(word);
        trie.put(&cps, freq, false, Vec::new(), true);
    };
    put(&mut trie, "type", 200);
    put(&mut trie, "rare", 63); // below MIN_SPLIT_FREQ (64)
    put(&mut trie, "good", 64); // at MIN_SPLIT_FREQ (64)
    put(&mut trie, "Ab", 127); // short-capped below 2 * MIN_SPLIT_FREQ (128)
    put(&mut trie, "Ok", 128); // short-capped at 2 * MIN_SPLIT_FREQ (128)
    put(&mut trie, "x", 220); // stray single letter (not `a` or `I`)
    put(&mut trie, "a", 220); // valid single-letter word

    let query_trie = |s: &str| -> Vec<String> {
        let cps = sebtype_english::utf8_decode(s);
        let xs = vec![-1; cps.len()];
        let ys = vec![-1; cps.len()];
        sebtype_english::suggest_memory_trie(&trie, &prox, &cps, &xs, &ys, None, 18)
            .into_iter()
            .map(|d| d.word)
            .collect()
    };

    assert!(
        !query_trie("typerare").iter().any(|w| w == "type rare"),
        "word-2 freq=63 must be filtered"
    );
    assert!(
        query_trie("typegood").iter().any(|w| w == "type good"),
        "word-2 freq=64 must be allowed"
    );
    assert!(
        !query_trie("typeAb").iter().any(|w| w == "type Ab"),
        "short-capped word-2 freq=127 must be filtered"
    );
    assert!(
        query_trie("typeOk").iter().any(|w| w == "type Ok"),
        "short-capped word-2 freq=128 must be allowed"
    );
    assert!(
        !query_trie("typex").iter().any(|w| w == "type x"),
        "stray single-letter word-2 'x' must be filtered"
    );
    assert!(
        query_trie("typea").iter().any(|w| w == "type a"),
        "valid single-letter word-2 'a' must be allowed"
    );

    // 2. End-to-end checks on the real en_US.dict lexicon.
    let mut dict = EnDict::new();
    assert!(dict.open_file(en_dict_path(), 0, 0));
    let query_dict = |s: &str| -> Vec<String> {
        let cps = sebtype_english::utf8_decode(s);
        let xs = vec![-1; cps.len()];
        let ys = vec![-1; cps.len()];
        suggest_en_dict(&dict, &prox, &cps, &xs, &ys, 18, None)
            .into_iter()
            .map(|d| d.word)
            .collect()
    };

    let hx = query_dict("hellox");
    assert!(
        !hx.iter().any(|w| w == "hello x"),
        "single-letter word-2 space split should be filtered: {hx:?}"
    );
    let ofthe = query_dict("ofthe");
    assert!(
        ofthe.iter().any(|w| w == "of the"),
        "expected valid space split 'of the' in {ofthe:?}"
    );
    let ina = query_dict("ina");
    assert!(
        ina.iter().any(|w| w == "in a"),
        "expected valid space split 'in a' in {ina:?}"
    );
}

#[test]
fn warm_lm_standalone_typos_and_ot_context_disambiguation() {
    let _g = lock_lm();
    let mut f = EnglishFixture::new("warm_lm_calibration", true);
    f.load_model();

    let commit_ranked = |f: &mut EnglishFixture, ctx: &str, typed: &str| -> String {
        f.en().set_context(ctx, "", false);
        f.type_keys_no_settle(typed);
        let ranked = f.ready_count();
        f.en().settle();
        assert!(f.ready(ranked), "ranking timed out for {ctx:?} + {typed:?}");
        f.type_str(" ");
        f.en().take_commit()
    };

    // en-04: `ot` context disambiguation using pure-context + hint pooling.
    for (ctx, expected) in [
        ("A cup ", "of "),
        ("A lot ", "of "),
        ("I want ", "to "),
        ("The book is ", "not "),
    ] {
        assert_eq!(
            commit_ranked(&mut f, ctx, "ot"),
            expected,
            "context={ctx:?} typed=\"ot\""
        );
    }

    // en-01: common standalone typos fixed with warm english.sblm (each evaluated independently).
    for (typo, expected) in [
        ("teh", "the "),
        ("waht", "what "),
        ("recieve", "receive "),
        ("seperate", "separate "),
        ("occured", "occurred "),
        ("acheive", "achieve "),
        ("definately", "definitely "),
        ("mispell", "misspell "),
        ("grammer", "grammar "),
        ("noticable", "noticeable "),
        ("definate", "definite "),
        ("foriegn", "foreign "),
        ("liason", "liaison "),
        ("catagory", "category "),
        ("changable", "changeable "),
        ("relavant", "relevant "),
    ] {
        f.en().forget();
        assert_eq!(
            commit_ranked(&mut f, "", typo),
            expected,
            "standalone typo={typo:?}"
        );
    }
}
