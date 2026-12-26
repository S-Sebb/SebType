//! Japanese settings, My words, learned-word store (`ja_my_words.tsv`, `ja_learned.*`, `ja_bigrams.tsv`),
//! and legacy Mozc profile reader/writer (`config1.db`, `user_dictionary.db`, `mozc_learned.*`, kept for
//! one-time v0.3.x upgrade migration and sync-bridge wire compatibility). Field numbers are Mozc's
//! protocol/config.proto and protocol/user_dictionary_storage.proto.

use crate::{proto, write_file};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const CONFIG: &str = "config1.db";
pub const DICTIONARIES: &str = "user_dictionary.db";
const SPACE_CHARACTER_FORM: u32 = 47; // FUNDAMENTAL_HALF_WIDTH = 2
const HISTORY_LEARNING_LEVEL: u32 = 50; // NO_HISTORY = 2
const DICTIONARY_NAME: &str = "SebType";
/// Where the sync put other devices' words before #273; My words shows them and moves them into
/// SebType's dictionary when it next saves.
const OLD_SYNC_DICTIONARY: &str = "SebType sync";
/// What the history files are: Mozc's learned conversions, and its predictions and character forms
/// (user_history_storage.cc names that file per OS); cform.db is older Mozcs'.
#[cfg(windows)]
#[allow(dead_code)]
const HISTORY: [&str; 4] = ["segment.db", "boundary.db", "history.db", "cform.db"];
#[cfg(not(windows))]
#[allow(dead_code)]
const HISTORY: [&str; 4] = ["segment.db", "boundary.db", ".history.db", "cform.db"];
/// The conversions picked here, which the sync uploads, and the other devices' the sync brings, in
/// <device>.txt, with the copy SebType's Mozc last learned in <device>.applied (core/src/mozc_learned.h, #409).
#[allow(dead_code)]
const LEARNED: &str = "mozc_learned.txt";
const OTHERS_LEARNED: &str = "mozc_learned";
const LEARNED_HEADER: &str = "# SebType mozc_learned 1\n"; // core's learned::kHeader
/// When Japanese was last forgotten, as core's learned::Forgotten: this PC's time, in seconds since 1970, then
/// device<TAB>time for each other device, its latest pick then by its own clock. No pick from before is learned again.
#[allow(dead_code)]
const FORGOTTEN: &str = "mozc_learned.forgotten";
/// core's learned::kMaxBytes: a larger record isn't read.
const MAX_LEARNED: usize = 1 << 20;
/// The parts of speech the window offers (State.ja-pos), as Mozc's PosType values.
pub const POS: [u64; 6] = [1, 4, 5, 9, 8, 15]; // 名詞 固有名詞 人名 地名 組織 顔文字

// --- SebType native Japanese store (`sebtype/japanese`, core/src/ja_store.h) ---
pub const JA_MY_WORDS: &str = "ja_my_words.tsv";
pub const JA_LEARNED_TSV: &str = "ja_learned.tsv";
pub const JA_LEARNED_WAL: &str = "ja_learned.wal";
pub const JA_LEARNED_FORGOTTEN: &str = "ja_learned.forgotten";
pub const JA_BIGRAMS_TSV: &str = "ja_bigrams.tsv";
pub const JA_LEARNED_DIR: &str = "ja_learned";
pub const JA_IMPORTED_DIR: &str = "ja_imported";
pub const JA_MIGRATED_STAMP: &str = "ja_migrated.stamp";
pub const JA_LEARNED_HEADER: &str = "# SebType ja_learned 1\n";
pub const MOZC_LEARNED_OWN: &str = "mozc_learned.own";
pub const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01 00:00:00 UTC (core/src/ja_store.h)

fn bad(e: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        r => r,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Japanese {
    pub half_width_space: bool,
}

pub fn load(dir: &Path) -> io::Result<Japanese> {
    let cfg = read(&dir.join(CONFIG))?;
    Ok(Japanese {
        half_width_space: proto::get_varint(&cfg, SPACE_CHARACTER_FORM).map_err(bad)? == Some(2),
    })
}

/// Learning off as an older Configurator wrote it (NO_HISTORY), which stopped history predictions too
/// (#374). Learning is sebtype.conf's now (crate::conf): the input method keeps Mozc's history read-only
/// while it is off. Only drop_old_learning removes this, once sebtype.conf holds it.
pub fn old_learning_off(dir: &Path) -> bool {
    read(&dir.join(CONFIG))
        .ok()
        .and_then(|cfg| proto::get_varint(&cfg, HISTORY_LEARNING_LEVEL).ok()?)
        == Some(2)
}
/// True when there was one (Mozc then needs a restart).
pub fn drop_old_learning(dir: &Path) -> io::Result<bool> {
    if !old_learning_off(dir) {
        return Ok(false);
    }
    let path = dir.join(CONFIG);
    write_file(
        &path,
        &proto::set_varint(&read(&path)?, HISTORY_LEARNING_LEVEL, None).map_err(bad)?,
    )
}

/// Writes config1.db, keeping every other field; true when it changed.
#[allow(dead_code)]
pub fn save(dir: &Path, j: &Japanese) -> io::Result<bool> {
    let path = dir.join(CONFIG);
    let cfg = read(&path)?;
    let cfg = proto::set_varint(&cfg, SPACE_CHARACTER_FORM, j.half_width_space.then_some(2))
        .map_err(bad)?;
    write_file(&path, &cfg)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub reading: String,
    pub word: String,
    pub pos: usize, // index into POS
    /// Mozc's part of speech when it isn't one of POS (a word from the phone or Mozc's own tool),
    /// kept as it is; pos is then 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mozc_pos: Option<u64>,
    /// The entry's other fields (its comment, ones a newer Mozc adds) as they are, kept when the
    /// dictionary is saved (#410).
    #[serde(skip)]
    pub rest: Vec<u8>,
}

impl Word {
    /// The same entry: reading, spelling and part of speech (Add allows one word as two parts of speech).
    pub fn same(&self, other: &Word) -> bool {
        (&self.reading, &self.word, self.pos, self.mozc_pos)
            == (&other.reading, &other.word, other.pos, other.mozc_pos)
    }
}

fn string(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn ours(dictionary: &[proto::Field]) -> bool {
    dictionary.iter().any(|f| {
        f.number == 3 && [DICTIONARY_NAME, OLD_SYNC_DICTIONARY].contains(&&*string(f.bytes))
    })
}

/// The words in SebType's dictionaries (other dictionaries, made with Mozc's own tool, are left alone).
pub fn words(dir: &Path) -> io::Result<Vec<Word>> {
    words_filtered(dir, true)
}

/// The words in non-SebType dictionaries (made with Mozc's own tool), for one-time migration into
/// `ja_imported/mozc_migrated.tsv`.
pub fn non_sebtype_words(dir: &Path) -> io::Result<Vec<Word>> {
    words_filtered(dir, false)
}

fn words_filtered(dir: &Path, want_ours: bool) -> io::Result<Vec<Word>> {
    let storage = read(&dir.join(DICTIONARIES))?;
    let mut words = vec![];
    for d in proto::fields(&storage)
        .map_err(bad)?
        .iter()
        .filter(|f| f.number == 2)
    {
        let fields = proto::fields(d.bytes).map_err(bad)?;
        if ours(&fields) != want_ours {
            continue;
        }
        for e in fields.iter().filter(|f| f.number == 4) {
            let (mut reading, mut word, mut mozc_pos) = (String::new(), String::new(), POS[0]);
            let mut rest = vec![];
            for f in proto::fields(e.bytes).map_err(bad)? {
                match f.number {
                    1 => reading = string(f.bytes),
                    2 => word = string(f.bytes),
                    5 => mozc_pos = f.varint.unwrap_or(POS[0]),
                    _ => rest.extend_from_slice(f.whole),
                }
            }
            if reading.is_empty() || word.is_empty() {
                continue;
            }
            let pos = POS.iter().position(|&p| p == mozc_pos);
            words.push(Word {
                reading,
                word,
                pos: pos.unwrap_or(0),
                mozc_pos: pos.is_none().then_some(mozc_pos),
                rest,
            });
        }
    }
    Ok(words)
}

/// Writes SebType's dictionary with words, taking in the old sync dictionary's.
pub fn save_words(dir: &Path, words: &[Word]) -> io::Result<bool> {
    let path = dir.join(DICTIONARIES);
    let storage = read(&path)?;
    let mut out = vec![];
    let (mut id, mut settings) = (None, vec![]);
    for f in proto::fields(&storage).map_err(bad)? {
        if f.number == 2 {
            let inner = proto::fields(f.bytes).map_err(bad)?;
            if ours(&inner) {
                if inner
                    .iter()
                    .any(|g| g.number == 3 && g.bytes == DICTIONARY_NAME.as_bytes())
                {
                    id = inner.iter().find(|g| g.number == 1).and_then(|g| g.varint);
                    // Its other fields (enabled, syncable) stay as they are.
                    inner
                        .iter()
                        .filter(|g| ![1, 3, 4].contains(&g.number))
                        .for_each(|g| settings.extend_from_slice(g.whole));
                }
                continue;
            }
        }
        out.extend_from_slice(f.whole);
    }
    // A new dictionary needs an id no other one has; the time in nanoseconds is one.
    let id = id.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    });
    let mut dict = proto::varint_field(1, id);
    dict.extend(proto::bytes_field(3, DICTIONARY_NAME.as_bytes()));
    dict.extend(settings);
    for w in words {
        let mut e = proto::bytes_field(1, w.reading.as_bytes());
        e.extend(proto::bytes_field(2, w.word.as_bytes()));
        let pos = w.mozc_pos.unwrap_or(POS[w.pos.min(POS.len() - 1)]);
        e.extend(proto::varint_field(5, pos));
        e.extend(&w.rest);
        dict.extend(proto::bytes_field(4, &e));
    }
    out.extend(proto::bytes_field(2, &dict));
    write_file(&path, &out)
}

/// Adds a word to the dictionary as it is now: the sync may have changed it since the window read it.
/// Returns the list written, for the window to show.
#[allow(dead_code)]
pub fn add_word(dir: &Path, word: Word) -> io::Result<Vec<Word>> {
    let mut all = words(dir)?;
    all.push(word);
    save_words(dir, &all)?;
    Ok(all)
}

/// Changes the word at i in all, keeping the entry's other fields (crate::put_in_place). A part of speech
/// the window doesn't offer stays unless another one is chosen.
pub fn edit_in(all: &mut Vec<Word>, i: usize, mut new: Word) {
    new.rest = all[i].rest.clone();
    if new.pos == all[i].pos {
        new.mozc_pos = all[i].mozc_pos;
    }
    crate::put_in_place(all, i, new, Word::same, |all, j| {
        all.remove(j);
    });
}

/// Changes the word at i of the dictionary as shown (edit_in), returning the list written. Nothing
/// changes, and the dictionary as it is now comes back as Err, when it is no longer as shown (the sync or
/// another window changed it): i may be another word now.
#[allow(dead_code)]
pub fn edit_word(
    dir: &Path,
    shown: &[Word],
    i: usize,
    new: Word,
) -> io::Result<Result<Vec<Word>, Vec<Word>>> {
    let mut all = words(dir)?;
    if all != shown {
        return Ok(Err(all));
    }
    edit_in(&mut all, i, new);
    save_words(dir, &all)?;
    Ok(Ok(all))
}

/// Removes the word at i of the dictionary as shown, as edit_word. Another entry of the same reading and
/// spelling stays: to the sync that word is still there.
#[allow(dead_code)]
pub fn remove_word(dir: &Path, shown: &[Word], i: usize) -> io::Result<bool> {
    let mut all = words(dir)?;
    if all != shown {
        return Ok(false);
    }
    all.remove(i);
    save_words(dir, &all).map(|_| true)
}

/// Readings are hiragana (Mozc matches the kana the romaji turns into).
pub fn valid_word(reading: &str, word: &str) -> bool {
    !word.trim().is_empty()
        && !reading.is_empty()
        && reading
            .chars()
            .all(|c| ('\u{3041}'..='\u{309f}').contains(&c) || c == 'ー')
}

/// How many of Mozc's legacy history files there are.
#[allow(dead_code)]
pub fn learned(dir: &Path) -> usize {
    HISTORY.iter().filter(|f| dir.join(f).exists()).count()
}

/// Deletes Mozc's history files when no daemon is running; how many there were. As
/// SebType's Mozc forgets (core/src/mozc_inprocess.cpp): the record of what was picked here is emptied, the
/// other devices' are kept as learned, and the time is kept, so only what any device picks from now on comes
/// back (#409).
#[allow(dead_code)]
pub fn forget(dir: &Path) -> io::Result<usize> {
    let mut n = 0;
    for f in HISTORY {
        match fs::remove_file(dir.join(f)) {
            Ok(()) => n += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // Read once: the times kept and the copies as learned are of the same records.
    let others = others_learned(dir);
    if dir.is_dir() {
        write_file(&dir.join(LEARNED), LEARNED_HEADER)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let before = String::from_utf8_lossy(&read(&dir.join(FORGOTTEN))?).into_owned();
        let mut devices: std::collections::BTreeMap<String, i64> = before
            .lines()
            .skip(1)
            .filter_map(|l| {
                let (device, time) = l.split_once('\t')?;
                Some((device.to_owned(), time.parse().ok()?))
            })
            .collect();
        for (name, text) in &others {
            let device = Path::new(&name).file_stem().unwrap_or_default();
            let seen = devices
                .entry(device.to_string_lossy().into_owned())
                .or_insert(0);
            *seen = (*seen).max(latest_pick(text));
        }
        let mut text = format!("{now}\n");
        for (device, time) in devices {
            text += &format!("{device}\t{time}\n");
        }
        write_file(&dir.join(FORGOTTEN), text)?;
    }
    for (name, text) in others {
        write_file(
            &dir.join(OTHERS_LEARNED)
                .join(name)
                .with_extension("applied"),
            text,
        )?;
    }
    Ok(n)
}

/// The latest pick in a record as core's Forget reads it (learned::latest, by every pick's time: that device's
/// clock may be ahead of this one's): 0 when there is none.
fn latest_pick(record: &[u8]) -> i64 {
    let text = String::from_utf8_lossy(record);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Some(lines) = text
        .strip_prefix(LEARNED_HEADER)
        .or_else(|| text.strip_prefix("# SebType mozc_learned 1\r\n"))
        .filter(|_| record.len() <= MAX_LEARNED)
    else {
        return 0;
    };
    // A last line without its newline was cut short: left out, as core does.
    let whole = &lines[..lines.rfind('\n').map_or(0, |i| i + 1)];
    whole
        .lines()
        .filter_map(
            |l| match l.trim_end_matches('\r').split('\t').collect::<Vec<_>>()[..] {
                [reading, written, time] if !reading.is_empty() && !written.is_empty() => {
                    time.parse::<i64>().ok()
                }
                _ => None,
            },
        )
        .max()
        .unwrap_or(0)
}

/// The other devices' learned conversions the sync brought (#409), by file name.
pub fn others_learned(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut out: Vec<_> = fs::read_dir(dir.join(OTHERS_LEARNED))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| Some((e.file_name(), fs::read(e.path()).ok()?)))
        .collect();
    out.sort();
    out
}

// --- Native SebType Japanese store helpers (`ja_my_words.tsv`, `ja_learned.*`, `ja_bigrams.tsv`) ---

/// Whether `dir` holds any legacy Mozc user data (matching `windows/src/server.cpp::hasMozcUserData`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn has_mozc_user_data(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    [
        "mozc_learned.txt",
        "mozc_learned.forgotten",
        "mozc_learned",
        "mozc_learned.own",
        "user_dictionary.db",
        "config1.db",
        "history.db",
    ]
    .iter()
    .any(|name| dir.join(name).exists())
}

/// Picks Windows' legacy Mozc profile folder (`LocalLow\Mozc` first, else `%LOCALAPPDATA%\Mozc`,
/// falling back to `LocalLow\Mozc`), matching `windows/src/server.cpp::legacyMozcDir()`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn legacy_mozc_dir_in(low: &Path, local: &Path) -> PathBuf {
    if has_mozc_user_data(low) {
        low.to_path_buf()
    } else if has_mozc_user_data(local) {
        local.to_path_buf()
    } else {
        low.to_path_buf()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaLearnedEntry {
    pub reading: String,
    pub surface: String,
    pub commits: i32,
    pub last_time: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaForgottenState {
    pub here: i64,
    pub devices: BTreeMap<String, i64>,
}

fn sanitize_tsv_field(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\t' && c != '\r' && c != '\n')
        .collect()
}

fn katakana_to_hiragana(s: &str) -> String {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x30A1..=0x30F6).contains(&u) {
                char::from_u32(u - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn parse_pos_type(pos_text: &str) -> u64 {
    let t = pos_text.trim();
    if t.is_empty() {
        return POS[0];
    }
    if let Ok(n) = t.parse::<u64>() {
        if n <= 44 {
            return n;
        }
    }
    match t {
        "品詞なし" | "NO_POS" => 0,
        "名詞" | "普通名詞" | "NOUN" => 1,
        "短縮よみ" | "ABBREVIATION" => 2,
        "サジェストのみ" | "SUGGESTION_ONLY" => 3,
        "固有名詞" | "PROPER_NOUN" => 4,
        "人名" | "PERSONAL_NAME" => 5,
        "姓" | "FAMILY_NAME" => 6,
        "名" | "FIRST_NAME" => 7,
        "組織" | "ORGANIZATION_NAME" => 8,
        "地名" | "地名その他" | "PLACE_NAME" => 9,
        "名詞サ変" | "さ変名詞" | "サ変名詞" | "SA_IRREGULAR_CONJUGATION_NOUN" => 10,
        "名詞形動" | "形容動詞" | "ADJECTIVE_VERBAL_NOUN" => 11,
        "数" | "NUMBER" => 12,
        "アルファベット" | "ALPHABET" => 13,
        "記号" | "SYMBOL" => 14,
        "顔文字" | "EMOTICON" => 15,
        "副詞" | "ADVERB" => 16,
        "連体詞" | "PRENOUN_ADJECTIVAL" => 17,
        "接続詞" | "CONJUNCTION" => 18,
        "感動詞" | "INTERJECTION" => 19,
        "接頭語" | "PREFIX" => 20,
        "助数詞" | "COUNTER_SUFFIX" => 21,
        "接尾一般" | "接尾語" | "GENERIC_SUFFIX" => 22,
        "接尾人名" | "PERSON_NAME_SUFFIX" => 23,
        "接尾地名" | "PLACE_NAME_SUFFIX" => 24,
        "形容詞" | "ADJECTIVE" => 40,
        "終助詞" | "SENTENCE_ENDING_PARTICLE" => 41,
        "句読点" | "PUNCTUATION" => 42,
        "独立語" | "FREE_STANDING_WORD" => 43,
        "抑制単語" | "SUPPRESSION_WORD" => 44,
        _ => POS[0],
    }
}

fn word_comment(w: &Word) -> String {
    if w.rest.is_empty() {
        return String::new();
    }
    proto::fields(&w.rest)
        .ok()
        .and_then(|fields| {
            fields
                .into_iter()
                .find(|f| f.number == 4)
                .map(|f| sanitize_tsv_field(&string(f.bytes)))
        })
        .unwrap_or_default()
}

fn read_optional_string(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Parses `ja_my_words.tsv` (`reading\tsurface[\tpos[\tcomment]]`).
pub fn parse_store_words(text: &str) -> Vec<Word> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with('!')
            || line.starts_with("//")
        {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 {
            continue;
        }
        let reading = katakana_to_hiragana(cols[0].trim());
        let word = cols[1].trim().to_string();
        if reading.is_empty() || word.is_empty() {
            continue;
        }
        let mozc_pos = cols.get(2).map_or(POS[0], |c| parse_pos_type(c));
        let comment = cols.get(3).map_or("", |c| c.trim());
        let rest = if comment.is_empty() {
            Vec::new()
        } else {
            proto::bytes_field(4, comment.as_bytes())
        };
        let pos = POS.iter().position(|&p| p == mozc_pos);
        out.push(Word {
            reading,
            word,
            pos: pos.unwrap_or(0),
            mozc_pos: pos.is_none().then_some(mozc_pos),
            rest,
        });
    }
    out
}

/// Formats `ja_my_words.tsv` matching `core/src/ja_store.cpp` (`reading\tsurface\tpos[\tcomment]\n`).
pub fn format_store_words(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        let pos = w.mozc_pos.unwrap_or(POS[w.pos.min(POS.len() - 1)]);
        out.push_str(&sanitize_tsv_field(&w.reading));
        out.push('\t');
        out.push_str(&sanitize_tsv_field(w.word.trim()));
        out.push('\t');
        out.push_str(&pos.to_string());
        let comment = word_comment(w);
        if !comment.is_empty() {
            out.push('\t');
            out.push_str(&comment);
        }
        out.push('\n');
    }
    out
}

/// Reads `ja_my_words.tsv`, treating only `NotFound` as empty and propagating all other I/O and UTF-8 errors.
pub fn try_store_words(dir: &Path) -> io::Result<Vec<Word>> {
    Ok(parse_store_words(&read_optional_string(
        &dir.join(JA_MY_WORDS),
    )?))
}

pub fn store_words(dir: &Path) -> Vec<Word> {
    try_store_words(dir).unwrap_or_default()
}

pub fn save_store_words(dir: &Path, words: &[Word]) -> io::Result<bool> {
    write_file(&dir.join(JA_MY_WORDS), format_store_words(words))
}

pub fn add_store_word(dir: &Path, word: Word) -> io::Result<Vec<Word>> {
    let mut all = try_store_words(dir)?;
    all.push(word);
    save_store_words(dir, &all)?;
    Ok(all)
}

pub fn edit_store_word(
    dir: &Path,
    shown: &[Word],
    i: usize,
    new: Word,
) -> io::Result<Result<Vec<Word>, Vec<Word>>> {
    let mut all = try_store_words(dir)?;
    if all != shown {
        return Ok(Err(all));
    }
    edit_in(&mut all, i, new);
    save_store_words(dir, &all)?;
    Ok(Ok(all))
}

pub fn remove_store_word(dir: &Path, shown: &[Word], i: usize) -> io::Result<bool> {
    let mut all = try_store_words(dir)?;
    if all != shown {
        return Ok(false);
    }
    all.remove(i);
    save_store_words(dir, &all).map(|_| true)
}

/// Parses `ja_learned.tsv` or `ja_learned.wal` (matching `core/src/ja_store.cpp::parseLearnedTsv`).
pub fn parse_ja_learned_tsv(text: &str) -> Vec<JaLearnedEntry> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let body = text
        .strip_prefix(JA_LEARNED_HEADER)
        .or_else(|| text.strip_prefix("# SebType ja_learned 1\r\n"))
        .unwrap_or(text);
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 || cols[0].is_empty() || cols[1].is_empty() {
            continue;
        }
        let (Ok(commits), Ok(last_time)) = (cols[2].parse::<i32>(), cols[3].parse::<i64>()) else {
            continue;
        };
        let deleted = cols.get(4).is_some_and(|v| *v == "1" || *v == "true");
        out.push(JaLearnedEntry {
            reading: cols[0].to_string(),
            surface: cols[1].to_string(),
            commits,
            last_time,
            deleted,
        });
    }
    out
}

/// Parses `mozc_learned.txt` (matching `core/src/ja_store.cpp::parseMozcLearnedTxt`).
pub fn parse_mozc_learned_txt(text: &str) -> Vec<JaLearnedEntry> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(lines) = text
        .strip_prefix(LEARNED_HEADER)
        .or_else(|| text.strip_prefix("# SebType mozc_learned 1\r\n"))
    else {
        return Vec::new();
    };
    let whole = &lines[..lines.rfind('\n').map_or(0, |i| i + 1)];
    let mut out = Vec::new();
    for line in whole.lines() {
        let line = line.trim_end_matches('\r');
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 3 || cols[0].is_empty() || cols[1].is_empty() {
            continue;
        }
        let Ok(last_time) = cols[2].parse::<i64>() else {
            continue;
        };
        out.push(JaLearnedEntry {
            reading: cols[0].to_string(),
            surface: cols[1].to_string(),
            commits: 1,
            last_time,
            deleted: false,
        });
    }
    out
}

pub fn format_ja_learned_tsv(entries: &[JaLearnedEntry]) -> String {
    let mut out = String::from(JA_LEARNED_HEADER);
    for e in entries {
        out.push_str(&sanitize_tsv_field(&e.reading));
        out.push('\t');
        out.push_str(&sanitize_tsv_field(&e.surface));
        out.push('\t');
        out.push_str(&e.commits.to_string());
        out.push('\t');
        out.push_str(&e.last_time.to_string());
        out.push('\t');
        out.push(if e.deleted { '1' } else { '0' });
        out.push('\n');
    }
    out
}

pub fn parse_ja_forgotten(text: &str) -> JaForgottenState {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut st = JaForgottenState::default();
    let mut lines = text.lines();
    if let Some(first) = lines.next() {
        if let Ok(t) = first.trim().parse::<i64>() {
            st.here = t;
        }
    }
    for line in lines {
        if let Some((dev, ts)) = line.trim_end_matches('\r').split_once('\t') {
            if !dev.is_empty() {
                if let Ok(t) = ts.trim().parse::<i64>() {
                    st.devices.insert(dev.to_string(), t);
                }
            }
        }
    }
    st
}

pub fn format_ja_forgotten(st: &JaForgottenState) -> String {
    let mut out = format!("{}\n", st.here);
    for (dev, t) in &st.devices {
        out.push_str(&format!("{}\t{t}\n", sanitize_tsv_field(dev)));
    }
    out
}

/// Reads this device's learned entries from `ja_learned.tsv` replayed with `ja_learned.wal`
/// (matching `core/src/ja_store.cpp::reload()`), treating only `NotFound` as empty and
/// propagating all other I/O and invalid-UTF-8 errors.
pub fn try_read_store_learned(dir: &Path) -> io::Result<Vec<JaLearnedEntry>> {
    let mut map: BTreeMap<(String, String), JaLearnedEntry> = BTreeMap::new();
    let mut apply = |items: Vec<JaLearnedEntry>| {
        for e in items {
            let key = (e.reading.clone(), e.surface.clone());
            match map.get_mut(&key) {
                None => {
                    map.insert(key, e);
                }
                Some(cur) if e.last_time >= cur.last_time => *cur = e,
                Some(_) => {}
            }
        }
    };
    let tsv = read_optional_string(&dir.join(JA_LEARNED_TSV))?;
    if !tsv.is_empty() {
        apply(parse_ja_learned_tsv(&tsv));
    }
    let wal = read_optional_string(&dir.join(JA_LEARNED_WAL))?;
    if !wal.is_empty() {
        apply(parse_ja_learned_tsv(&wal));
    }
    Ok(map.into_values().collect())
}

/// Best-effort helper for read-only callers/tests; sync & forget paths use `try_read_store_learned`.
#[allow(dead_code)]
pub fn read_store_learned(dir: &Path) -> Vec<JaLearnedEntry> {
    try_read_store_learned(dir).unwrap_or_default()
}

/// Exports this device's native Japanese learned entries in `# SebType mozc_learned 1` wire format
/// so `sebtype_sync.py` stays backward-compatible with v0.3.x Android & Windows peers.
/// Returns `Ok(None)` when no learned or forgotten state exists yet; returns `Ok(Some(LEARNED_HEADER))`
/// after Forget so the next sync clears the server copy.
pub fn export_learned_as_mozc_txt(dir: &Path) -> io::Result<Option<String>> {
    let has_any = dir.join(JA_LEARNED_TSV).exists()
        || dir.join(JA_LEARNED_WAL).exists()
        || dir.join(JA_LEARNED_FORGOTTEN).exists();
    if !has_any {
        return Ok(None);
    }
    let forgotten = parse_ja_forgotten(&read_optional_string(&dir.join(JA_LEARNED_FORGOTTEN))?);
    let mut entries: Vec<JaLearnedEntry> = try_read_store_learned(dir)?
        .into_iter()
        .filter(|e| {
            !e.deleted && e.commits > 0 && (forgotten.here == 0 || e.last_time > forgotten.here)
        })
        .collect();
    entries.sort_by(|a, b| {
        a.last_time
            .cmp(&b.last_time)
            .then_with(|| a.reading.cmp(&b.reading))
            .then_with(|| a.surface.cmp(&b.surface))
    });
    // Keep the newest lines within MAX_LEARNED so peers never reject an oversized record.
    let lines: Vec<String> = entries
        .into_iter()
        .map(|e| {
            format!(
                "{}\t{}\t{}\n",
                sanitize_tsv_field(&e.reading),
                sanitize_tsv_field(&e.surface),
                e.last_time
            )
        })
        .collect();
    let mut kept_bytes = LEARNED_HEADER.len();
    let mut start = lines.len();
    while start > 0 {
        let next = lines[start - 1].len();
        if kept_bytes + next > MAX_LEARNED {
            break;
        }
        kept_bytes += next;
        start -= 1;
    }
    let mut out = String::with_capacity(kept_bytes);
    out.push_str(LEARNED_HEADER);
    for line in &lines[start..] {
        out.push_str(line);
    }
    Ok(Some(out))
}

fn collect_dir_files(dir: &Path, exts: &[&str]) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let p = entry.path();
        match fs::metadata(&p) {
            Ok(m) if m.is_file() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| exts.iter().any(|&want| ext.eq_ignore_ascii_case(want)))
        {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

/// Synced peer learned snapshots inside `<ja_dir>/ja_learned/*.{tsv,txt}` and `<ja_dir>/mozc_learned/*.txt`.
/// Propagates directory enumeration errors so unreadable sync trees fail closed before deletion.
pub fn store_synced_snapshots(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = collect_dir_files(&dir.join(JA_LEARNED_DIR), &["tsv", "txt"])?;
    out.extend(collect_dir_files(&dir.join(OTHERS_LEARNED), &["txt"])?);
    out.sort();
    Ok(out)
}

/// Synced peer learned snapshots inside `<bridge_mozc>/mozc_learned/*.txt`.
/// Propagates directory enumeration errors so unreadable sync trees fail closed before deletion.
pub fn bridge_learned_snapshots(bridge_mozc: &Path) -> io::Result<Vec<PathBuf>> {
    collect_dir_files(&bridge_mozc.join(OTHERS_LEARNED), &["txt"])
}

/// Returns how many learned sources currently hold data (live own entries, WAL, bigrams, or peer snapshots).
pub fn store_learned_count(dir: &Path, bridge_snaps: &[PathBuf]) -> io::Result<usize> {
    let mut n = store_synced_snapshots(dir)?.len() + bridge_snaps.len();
    if !try_read_store_learned(dir)?.is_empty() {
        n += 1;
    }
    if dir.join(JA_BIGRAMS_TSV).is_file() {
        n += 1;
    }
    Ok(n)
}

fn validate_and_max_snapshot_time(snap: &Path, raw: &str) -> io::Result<i64> {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if text.trim().is_empty() {
        return Ok(0);
    }
    let tsv_header = JA_LEARNED_HEADER.trim_end_matches('\n');
    let txt_header = LEARNED_HEADER.trim_end_matches('\n');
    let is_tsv = snap
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tsv"))
        || text.starts_with(tsv_header);
    if is_tsv {
        let rest = if let Some(r) = text
            .strip_prefix(JA_LEARNED_HEADER)
            .or_else(|| text.strip_prefix("# SebType ja_learned 1\r\n"))
        {
            r
        } else if text.trim_end_matches(['\r', '\n']) == tsv_header {
            ""
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("malformed ja_learned snapshot header: {}", snap.display()),
            ));
        };
        let mut max_t = 0i64;
        for line in rest.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[0].is_empty() || cols[1].is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("malformed ja_learned snapshot row: {}", snap.display()),
                ));
            }
            let (Ok(_), Ok(last_time)) = (cols[2].parse::<i32>(), cols[3].parse::<i64>()) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "malformed ja_learned snapshot timestamp: {}",
                        snap.display()
                    ),
                ));
            };
            max_t = max_t.max(last_time);
        }
        return Ok(max_t);
    }

    let rest = if let Some(r) = text
        .strip_prefix(LEARNED_HEADER)
        .or_else(|| text.strip_prefix("# SebType mozc_learned 1\r\n"))
    {
        r
    } else if text.trim_end_matches(['\r', '\n']) == txt_header {
        ""
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("malformed mozc_learned snapshot header: {}", snap.display()),
        ));
    };
    let whole = &rest[..rest.rfind('\n').map_or(0, |i| i + 1)];
    let mut max_t = 0i64;
    for line in whole.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 3 || cols[0].is_empty() || cols[1].is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("malformed mozc_learned snapshot row: {}", snap.display()),
            ));
        }
        let Ok(last_time) = cols[2].parse::<i64>() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "malformed mozc_learned snapshot timestamp: {}",
                    snap.display()
                ),
            ));
        };
        max_t = max_t.max(last_time);
    }
    Ok(max_t)
}

/// Reads and validates per-device timestamps from on-disk synced snapshots (`ja_learned/*.{tsv,txt}`
/// and `mozc_learned/*.txt`), propagating snapshot read and parse errors so callers can fail closed
/// before invoking destructive Forget operations. Empty/header-only snapshots (`max_t == 0`) are omitted.
pub fn read_snapshot_watermarks(snaps: &[PathBuf]) -> io::Result<BTreeMap<String, i64>> {
    let mut out: BTreeMap<String, i64> = BTreeMap::new();
    for snap in snaps {
        let Some(dev) = snap
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let text = match fs::read_to_string(snap) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let max_t = validate_and_max_snapshot_time(snap, &text)?;
        if max_t > 0 {
            let slot = out.entry(dev).or_insert(0);
            *slot = (*slot).max(max_t);
        }
    }
    Ok(out)
}

/// Persists pre-validated per-device watermarks into `ja_learned.forgotten` without advancing `here`
/// (which `JaStore::forget()` / `forget_store()` advances only when local history is forgotten).
/// Returns `Ok(true)` only when at least one device watermark strictly increased.
pub fn write_snapshot_watermarks(dir: &Path, incoming: &BTreeMap<String, i64>) -> io::Result<bool> {
    if incoming.is_empty() {
        return Ok(false);
    }
    let mut wm = parse_ja_forgotten(&read_optional_string(&dir.join(JA_LEARNED_FORGOTTEN))?);
    let mut changed = false;
    for (dev, &max_t) in incoming {
        if max_t <= 0 {
            continue;
        }
        let cur = wm.devices.get(dev).copied().unwrap_or(0);
        if max_t > cur {
            wm.devices.insert(dev.clone(), max_t);
            changed = true;
        }
    }
    if changed {
        fs::create_dir_all(dir)?;
        write_file(&dir.join(JA_LEARNED_FORGOTTEN), format_ja_forgotten(&wm))?;
    }
    Ok(changed)
}

/// Persists per-device watermarks from on-disk synced snapshots (`ja_learned/*.{tsv,txt}` and
/// `mozc_learned/*.txt`) into `ja_learned.forgotten`, propagating snapshot read errors.
/// Returns `Ok(true)` when `ja_learned.forgotten` was updated.
#[allow(dead_code)]
pub fn record_snapshot_watermarks(dir: &Path, snaps: &[PathBuf]) -> io::Result<bool> {
    let incoming = read_snapshot_watermarks(snaps)?;
    write_snapshot_watermarks(dir, &incoming)
}

/// Fail-closed Japanese Forget shared by Linux (D-Bus `Forget("ja")`) and Windows (`sebtype-server.exe /forget:ja`).
/// Reads, validates, and persists all on-disk peer snapshot watermarks (`ja_learned/*`, `mozc_learned/*`,
/// and `sync-bridge/mozc/mozc_learned/*`) BEFORE invoking destructive `run_forget`, then removes stale
/// snapshots and the bridge upload copy, and invokes `reload` if any watermark strictly increased.
pub fn forget_with(
    dir: &Path,
    bridge_mozc: &Path,
    run_forget: impl FnOnce() -> io::Result<()>,
    reload: impl FnOnce(),
) -> io::Result<usize> {
    let bridge = bridge_learned_snapshots(bridge_mozc)?;
    let snaps = store_synced_snapshots(dir)?;
    let mut all_snaps = snaps.clone();
    all_snaps.extend(bridge.iter().cloned());
    let snap_wms = read_snapshot_watermarks(&all_snaps)?;
    let n = store_learned_count(dir, &bridge)?;
    // Persist peer watermarks BEFORE running destructive forget so a write failure aborts safely
    // and JaStore::forget() merges these watermarks when advancing `here` and removing local files.
    let wm_updated = write_snapshot_watermarks(dir, &snap_wms)?;
    run_forget()?;
    for p in &snaps {
        crate::rime::remove_if_present(p)?;
    }
    for p in &bridge {
        crate::rime::remove_if_present(p)?;
    }
    crate::rime::remove_if_present(&bridge_mozc.join(LEARNED))?;
    if wm_updated {
        reload();
    }
    Ok(n)
}

/// Deletes SebType's native Japanese learned files when no engine process is running, persisting
/// `ja_learned.forgotten` watermarks BEFORE deleting local files so a future sync pull never
/// resurrects forgotten words (matching `core/src/ja_store.cpp::forget()`).
#[cfg_attr(windows, allow(dead_code))]
pub fn forget_store(dir: &Path) -> io::Result<usize> {
    let snaps = store_synced_snapshots(dir)?;
    let incoming = read_snapshot_watermarks(&snaps)?;
    let n = store_learned_count(dir, &[])?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(EARLIEST_TIME, |d| d.as_secs() as i64);
    let mut wm = parse_ja_forgotten(&read_optional_string(&dir.join(JA_LEARNED_FORGOTTEN))?);
    let max_own = try_read_store_learned(dir)?
        .iter()
        .map(|e| e.last_time)
        .max()
        .unwrap_or(0);
    wm.here = wm.here.max(now).max(max_own);
    for (dev, max_t) in incoming {
        let cur = wm.devices.get(&dev).copied().unwrap_or(0);
        if max_t > cur {
            wm.devices.insert(dev, max_t);
        }
    }
    if dir.is_dir() || n > 0 || !wm.devices.is_empty() {
        fs::create_dir_all(dir)?;
        write_file(&dir.join(JA_LEARNED_FORGOTTEN), format_ja_forgotten(&wm))?;
    }
    for name in [JA_LEARNED_TSV, JA_LEARNED_WAL, JA_BIGRAMS_TSV] {
        crate::rime::remove_if_present(&dir.join(name))?;
    }
    for snap in &snaps {
        crate::rime::remove_if_present(snap)?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_dictionary_round_trip_keeping_other_data() {
        // In the crate's target/, not /tmp (#211); removed when the test passes.
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/test-tmp/mozc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // A config with setup-ime's keymap fields (41, 42) and another dictionary made by Mozc's tool.
        let mut cfg = proto::varint_field(41, 0);
        cfg.extend(proto::bytes_field(42, b"keymap"));
        fs::write(d.join(CONFIG), &cfg).unwrap();
        let mut other = proto::varint_field(1, 7);
        other.extend(proto::bytes_field(3, "辞書".as_bytes()));
        let mut storage = proto::varint_field(1, 1);
        storage.extend(proto::bytes_field(2, &other));
        fs::write(d.join(DICTIONARIES), &storage).unwrap();

        assert_eq!(load(&d).unwrap(), Japanese::default());
        let j = Japanese {
            half_width_space: true,
        };
        assert!(save(&d, &j).unwrap());
        assert_eq!(load(&d).unwrap(), j);
        assert!(save(&d, &Japanese::default()).unwrap());
        assert_eq!(fs::read(d.join(CONFIG)).unwrap(), cfg);
        // An older Configurator's learning off (NO_HISTORY, #374): another setting's save keeps it, as
        // learning may not be in sebtype.conf yet; drop_old_learning removes it.
        let mut old = cfg.clone();
        old.extend(proto::varint_field(HISTORY_LEARNING_LEVEL, 2));
        fs::write(d.join(CONFIG), &old).unwrap();
        assert!(old_learning_off(&d));
        assert!(save(
            &d,
            &Japanese {
                half_width_space: true
            }
        )
        .unwrap());
        assert!(old_learning_off(&d));
        assert!(save(&d, &Japanese::default()).unwrap());
        assert!(drop_old_learning(&d).unwrap());
        assert!(!old_learning_off(&d));
        assert!(!drop_old_learning(&d).unwrap());
        assert_eq!(fs::read(d.join(CONFIG)).unwrap(), cfg);

        let w = vec![Word {
            reading: "せぶ".into(),
            word: "SebType".into(),
            pos: 1,
            ..Default::default()
        }];
        save_words(&d, &w).unwrap();
        save_words(&d, &w).unwrap();
        assert_eq!(words(&d).unwrap(), w);
        let all = fs::read(d.join(DICTIONARIES)).unwrap();
        let dicts = proto::fields(&all)
            .unwrap()
            .into_iter()
            .filter(|f| f.number == 2)
            .count();
        assert_eq!(
            dicts, 2,
            "the other dictionary stays and SebType's isn't duplicated"
        );
        assert!(all.starts_with(&storage));
        assert!(valid_word("せぶ", "SebType") && !valid_word("seb", "SebType"));
        fs::remove_dir_all(&d).unwrap();
    }

    /// #273: words the sync brought before #273, in a dictionary of their own, show in My words and
    /// can be removed there; a part of speech the window doesn't offer stays as it was.
    #[test]
    fn synced_words_show_and_can_be_removed() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/mozc-sync-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let entry = |reading: &str, word: &str, pos: u64| {
            let mut e = proto::bytes_field(1, reading.as_bytes());
            e.extend(proto::bytes_field(2, word.as_bytes()));
            e.extend(proto::varint_field(5, pos));
            proto::bytes_field(4, &e)
        };
        let dictionary = |id: u64, name: &str, entries: &[Vec<u8>]| {
            let mut dict = proto::varint_field(1, id);
            dict.extend(proto::bytes_field(3, name.as_bytes()));
            entries.iter().for_each(|e| dict.extend(e));
            proto::bytes_field(2, &dict)
        };
        let mut storage = dictionary(3, "辞書", &[entry("じしょ", "辞書語", 1)]);
        storage.extend(dictionary(5, DICTIONARY_NAME, &[entry("もふ", "モフ", 1)]));
        storage.extend(dictionary(
            6,
            OLD_SYNC_DICTIONARY,
            &[entry("ぴぴ", "ピピ", 0), entry("ぷる", "プル", 5)],
        ));
        fs::write(d.join(DICTIONARIES), &storage).unwrap();

        let shown = |d: &Path| -> Vec<(String, usize, Option<u64>)> {
            words(d)
                .unwrap()
                .into_iter()
                .map(|w| (w.word, w.pos, w.mozc_pos))
                .collect()
        };
        // The window's row: the nth entry the same as w, in the dictionary as shown (read now).
        let at = |w: &Word, n: usize| {
            let shown = words(&d).unwrap();
            let i = (0..shown.len())
                .filter(|&i| shown[i].same(w))
                .nth(n)
                .unwrap();
            (shown, i)
        };
        let edit = |old: &Word, n, new| {
            let (shown, i) = at(old, n);
            assert_eq!(
                edit_word(&d, &shown, i, new).unwrap(),
                Ok(words(&d).unwrap())
            );
        };
        let remove = |old: &Word, n| {
            let (shown, i) = at(old, n);
            assert!(remove_word(&d, &shown, i).unwrap());
        };
        assert_eq!(
            shown(&d),
            [
                ("モフ".into(), 0, None),
                ("ピピ".into(), 0, Some(0)), // 品詞なし, which the window doesn't offer
                ("プル".into(), 2, None),    // 人名
            ]
        );
        let pul = Word {
            reading: "ぷる".into(),
            word: "プル".into(),
            pos: 2,
            ..Default::default()
        };
        remove(&pul, 0);
        assert_eq!(
            shown(&d),
            [("モフ".into(), 0, None), ("ピピ".into(), 0, Some(0))]
        );
        // Edit (#410) finds the entry by its part of speech too, Mozc's own one (as the window passes it on)
        // included, and a word edited into one already there leaves one entry, in the edited one's place.
        let word = |reading: &str, word: &str, pos, mozc_pos| Word {
            reading: reading.into(),
            word: word.into(),
            pos,
            mozc_pos,
            rest: vec![],
        };
        let pipi = word("ぴぴ", "ピピピ", 0, Some(0));
        edit(&word("ぴぴ", "ピピ", 0, Some(0)), 0, pipi.clone());
        assert_eq!(
            shown(&d),
            [("モフ".into(), 0, None), ("ピピピ".into(), 0, Some(0))]
        );
        edit(&pipi, 0, word("ぴぴ", "ピピピ", 2, None));
        assert_eq!(shown(&d)[1], ("ピピピ".into(), 2, None));
        edit(
            &word("もふ", "モフ", 0, None),
            0,
            word("ぴぴ", "ピピピ", 2, None),
        );
        assert_eq!(shown(&d), [("ピピピ".into(), 2, None)]);
        edit(
            &word("ぴぴ", "ピピピ", 2, None),
            0,
            word("ぴぴ", "ピピ", 0, None),
        );
        let all = fs::read(d.join(DICTIONARIES)).unwrap();
        let names: Vec<_> = proto::fields(&all)
            .unwrap()
            .iter()
            .filter(|f| f.number == 2)
            .map(|f| {
                let inner = proto::fields(f.bytes).unwrap();
                string(inner.iter().find(|g| g.number == 3).unwrap().bytes)
            })
            .collect();
        assert_eq!(
            names,
            ["辞書", DICTIONARY_NAME],
            "one SebType dictionary, Mozc's own kept"
        );
        assert!(String::from_utf8_lossy(&all).contains("ピピ"));

        // One word as two parts of speech (Add allows it): Edit changes the one chosen, and the other's
        // comment (Mozc's entry field 4) stays through Edit and Add.
        let comment = proto::bytes_field(4, "テスト用".as_bytes());
        let noun = Word {
            rest: comment.clone(),
            ..word("もふ", "モフ", 0, None)
        };
        save_words(&d, &[noun.clone(), word("もふ", "モフ", 1, None)]).unwrap();
        edit(
            &word("もふ", "モフ", 1, None),
            0,
            word("もふ", "モフモフ", 1, None),
        );
        // Add returns the list written, which the window keeps as shown: the next Edit must match it.
        let added = add_word(&d, word("ぷる", "プル", 2, None)).unwrap();
        assert_eq!(added, words(&d).unwrap());
        assert_eq!(
            words(&d).unwrap(),
            [
                noun,
                word("もふ", "モフモフ", 1, None),
                word("ぷる", "プル", 2, None)
            ]
        );
        edit(
            &word("もふ", "モフ", 0, None),
            0,
            word("もふ", "もふ", 0, None),
        );
        assert_eq!(
            words(&d).unwrap()[0].rest,
            comment,
            "the edited entry keeps its comment"
        );
        // Delete too removes only the entry chosen.
        let (noun, name) = (word("もふ", "モフ", 0, None), word("もふ", "モフ", 1, None));
        save_words(&d, &[noun.clone(), name.clone()]).unwrap();
        remove(&name, 0);
        assert_eq!(words(&d).unwrap(), std::slice::from_ref(&noun));
        // Of two identical entries with their own comments, Edit and Delete change the one chosen (its
        // occurrence), and Edit keeps that one's comment.
        let with = |comment: &str| Word {
            rest: proto::bytes_field(4, comment.as_bytes()),
            ..noun.clone()
        };
        save_words(&d, &[with("一"), with("二")]).unwrap();
        edit(&noun, 1, word("もふ", "モフー", 0, None));
        assert_eq!(
            words(&d).unwrap(),
            [
                with("一"),
                Word {
                    word: "モフー".into(),
                    ..with("二")
                }
            ]
        );
        save_words(&d, &[with("一"), with("二")]).unwrap();
        remove(&noun, 1);
        assert_eq!(words(&d).unwrap(), [with("一")]);
        // The dictionary changed since it was shown (the sync took out the first of three identical
        // entries): the shown second row would now be the third, so Edit and Delete change nothing.
        let shown = [with("一"), with("二"), with("三")];
        save_words(&d, &shown[1..]).unwrap();
        assert_eq!(
            edit_word(&d, &shown, 1, word("もふ", "モフー", 0, None)).unwrap(),
            Err(shown[1..].to_vec())
        );
        assert!(!remove_word(&d, &shown, 1).unwrap());
        assert_eq!(words(&d).unwrap(), shown[1..]);
        fs::remove_dir_all(&d).unwrap();
    }

    /// Forgetting with no Mozc running (#375, #409): the history goes, this PC's record of its picks is
    /// emptied (the next sync uploads it so), and the other devices' records are kept as learned.
    #[test]
    fn forgetting_empties_the_record_and_keeps_the_others_as_learned() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/mozc-forget-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(OTHERS_LEARNED)).unwrap();
        fs::write(d.join(HISTORY[0]), "made up").unwrap();
        fs::write(
            d.join(LEARNED),
            format!("{LEARNED_HEADER}もふしゃ\t模符社\t100\n"),
        )
        .unwrap();
        // The phone's latest pick by its own clock is kept, not a last line cut short; a device kept from an
        // earlier Forget stays.
        let phone = format!(
            "{LEARNED_HEADER}ぷるしゃ\t普留社\t1600000090\nぷるしゃ\t不留社\t1600000100\nぷ\t符\t1"
        );
        fs::write(d.join(OTHERS_LEARNED).join("phone.txt"), &phone).unwrap();
        fs::write(
            d.join(FORGOTTEN),
            "1500000000\nlaptop\t1600000440\nphone\t1600000050\n",
        )
        .unwrap();
        assert_eq!(forget(&d).unwrap(), 1);
        assert!(!d.join(HISTORY[0]).exists());
        assert_eq!(fs::read_to_string(d.join(LEARNED)).unwrap(), LEARNED_HEADER);
        let forgotten = fs::read_to_string(d.join(FORGOTTEN)).unwrap();
        let (here, devices) = forgotten.split_once('\n').unwrap();
        assert!(here.parse::<i64>().unwrap() > 1_700_000_000);
        assert_eq!(devices, "laptop\t1600000440\nphone\t1600000100\n");
        assert_eq!(
            fs::read_to_string(d.join(OTHERS_LEARNED).join("phone.applied")).unwrap(),
            phone
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn native_ja_store_words_learned_export_and_forget_watermarks() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/ja-store-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(OTHERS_LEARNED)).unwrap();

        // 1. My words CRUD in ja_my_words.tsv preserves POS, custom mozc_pos, and comments.
        let comment = proto::bytes_field(4, "テスト".as_bytes());
        let w1 = Word {
            reading: "せぶ".into(),
            word: "SebType".into(),
            pos: 1, // 固有名詞 (4)
            mozc_pos: None,
            rest: comment.clone(),
        };
        let w2 = Word {
            reading: "ぴぴ".into(),
            word: "ピピ".into(),
            pos: 0,
            mozc_pos: Some(0), // 品詞なし (0)
            rest: vec![],
        };
        save_store_words(&d, &[w1.clone(), w2.clone()]).unwrap();
        assert_eq!(store_words(&d), vec![w1.clone(), w2.clone()]);
        let raw_tsv = fs::read_to_string(d.join(JA_MY_WORDS)).unwrap();
        assert_eq!(raw_tsv, "せぶ\tSebType\t4\tテスト\nぴぴ\tピピ\t0\n");

        let shown = store_words(&d);
        let edited = edit_store_word(
            &d,
            &shown,
            0,
            Word {
                reading: "せぶ".into(),
                word: "SebType2".into(),
                pos: 1,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(edited[0].word, "SebType2");
        assert_eq!(edited[0].rest, comment, "edit preserves comment");
        assert!(remove_store_word(&d, &edited, 1).unwrap());
        assert_eq!(store_words(&d).len(), 1);

        // 2. Learned replay (TSV + WAL) and mozc_learned.txt export respects tombstones & forget cutoff.
        fs::write(
            d.join(JA_LEARNED_TSV),
            format!("{JA_LEARNED_HEADER}きしゃ\t汽車\t2\t1700000010\t0\nかんじ\t幹事\t1\t1700000020\t0\n"),
        )
        .unwrap();
        fs::write(
            d.join(JA_LEARNED_WAL),
            "かんじ\t幹事\t0\t1700000030\t1\nとうき\t冬季\t1\t1700000040\t0\n",
        )
        .unwrap();
        let exported = export_learned_as_mozc_txt(&d).unwrap().unwrap();
        assert_eq!(
            exported,
            format!("{LEARNED_HEADER}きしゃ\t汽車\t1700000010\nとうき\t冬季\t1700000040\n")
        );

        // 3. Offline forget records peer watermarks, removes learned/wal/bigrams/snapshots, keeps My words,
        // and exports header-only mozc_learned.txt so sync clears the server copy.
        fs::write(d.join(JA_BIGRAMS_TSV), "# SebType ja_bigrams 1\n").unwrap();
        fs::write(
            d.join(OTHERS_LEARNED).join("phone.txt"),
            format!("{LEARNED_HEADER}せいか\t聖火\t1700000500\n"),
        )
        .unwrap();
        assert!(forget_store(&d).unwrap() >= 2);
        assert!(!d.join(JA_LEARNED_TSV).exists());
        assert!(!d.join(JA_LEARNED_WAL).exists());
        assert!(!d.join(JA_BIGRAMS_TSV).exists());
        assert!(!d.join(OTHERS_LEARNED).join("phone.txt").exists());
        assert_eq!(store_words(&d).len(), 1, "My words preserved");
        let wm = parse_ja_forgotten(&fs::read_to_string(d.join(JA_LEARNED_FORGOTTEN)).unwrap());
        assert!(wm.here > 1_700_000_000);
        assert_eq!(wm.devices.get("phone"), Some(&1_700_000_500));
        assert_eq!(
            export_learned_as_mozc_txt(&d).unwrap().as_deref(),
            Some(LEARNED_HEADER)
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn snapshot_read_error_fails_ja_forget_without_deleting_snapshot() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/ja-snap-err-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        let snap = d.join(OTHERS_LEARNED).join("phone.txt");
        fs::create_dir_all(snap.parent().unwrap()).unwrap();
        // Invalid UTF-8 bytes make fs::read_to_string return InvalidData so record_snapshot_watermarks
        // and forget_store must fail closed instead of deleting the snapshot with watermark 0.
        fs::write(&snap, [0xffu8, 0xfe, 0xfd]).unwrap();
        assert!(record_snapshot_watermarks(&d, std::slice::from_ref(&snap)).is_err());
        assert!(forget_store(&d).is_err());
        assert!(snap.is_file(), "unreadable snapshot must not be deleted");

        // An empty/header-only snapshot (max_t == 0) must not spuriously mark watermarks changed.
        fs::write(&snap, LEARNED_HEADER).unwrap();
        assert!(!record_snapshot_watermarks(&d, std::slice::from_ref(&snap)).unwrap());
        assert!(!d.join(JA_LEARNED_FORGOTTEN).exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn forget_with_validates_snapshots_before_forgetting_and_cleans_bridge() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/ja-forget-with-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        let ja_dir = d.join("japanese");
        let bridge_mozc = d.join("sync-bridge").join("mozc");
        fs::create_dir_all(ja_dir.join(OTHERS_LEARNED)).unwrap();
        fs::create_dir_all(bridge_mozc.join(OTHERS_LEARNED)).unwrap();

        fs::write(
            ja_dir.join(JA_LEARNED_TSV),
            format!("{JA_LEARNED_HEADER}きしゃ\t汽車\t2\t1700000010\t0\n"),
        )
        .unwrap();
        let bad_snap = bridge_mozc.join(OTHERS_LEARNED).join("phone.txt");
        fs::write(&bad_snap, [0xffu8, 0xfe, 0xfd]).unwrap();

        // Fail-closed: corrupt bridge snapshot must abort BEFORE run_forget is ever called.
        let mut called = false;
        let err = forget_with(
            &ja_dir,
            &bridge_mozc,
            || {
                called = true;
                Ok(())
            },
            || panic!("reload must not run on error"),
        );
        assert!(err.is_err());
        assert!(
            !called,
            "run_forget must not run when snapshot validation fails"
        );
        assert!(ja_dir.join(JA_LEARNED_TSV).is_file());
        assert!(bad_snap.is_file());

        // Valid snapshots: run_forget runs, watermarks persist, snapshots + bridge mozc_learned.txt
        // are removed, and reload is invoked because watermarks strictly increased.
        fs::write(
            &bad_snap,
            format!("{LEARNED_HEADER}せいか\t聖火\t1700000800\n"),
        )
        .unwrap();
        let store_snap = ja_dir.join(OTHERS_LEARNED).join("tablet.txt");
        fs::write(
            &store_snap,
            format!("{LEARNED_HEADER}かんじ\t幹事\t1700000700\n"),
        )
        .unwrap();
        let bridge_own_txt = bridge_mozc.join(LEARNED);
        fs::write(
            &bridge_own_txt,
            format!("{LEARNED_HEADER}きしゃ\t汽車\t1700000010\n"),
        )
        .unwrap();

        let mut reloaded = 0usize;
        let count = forget_with(
            &ja_dir,
            &bridge_mozc,
            || {
                called = true;
                // Watermarks must already be persisted on disk BEFORE run_forget runs!
                let pre_wm = parse_ja_forgotten(
                    &fs::read_to_string(ja_dir.join(JA_LEARNED_FORGOTTEN)).unwrap(),
                );
                assert_eq!(pre_wm.devices.get("phone"), Some(&1_700_000_800));
                assert_eq!(pre_wm.devices.get("tablet"), Some(&1_700_000_700));
                assert_eq!(pre_wm.here, 0, "here must not advance before run_forget");
                forget_store(&ja_dir).map(|_| ())
            },
            || reloaded += 1,
        )
        .unwrap();
        assert!(called);
        assert!(count >= 3);
        assert_eq!(reloaded, 1);
        assert!(!bad_snap.exists());
        assert!(!store_snap.exists());
        assert!(!bridge_own_txt.exists());
        let wm =
            parse_ja_forgotten(&fs::read_to_string(ja_dir.join(JA_LEARNED_FORGOTTEN)).unwrap());
        assert!(wm.here > 1_700_000_000);
        assert_eq!(wm.devices.get("phone"), Some(&1_700_000_800));
        assert_eq!(wm.devices.get("tablet"), Some(&1_700_000_700));

        // Second forget with no snapshots does not spuriously reload.
        forget_with(&ja_dir, &bridge_mozc, || Ok(()), || reloaded += 1).unwrap();
        assert_eq!(reloaded, 1);

        // If persisting ja_learned.forgotten fails (obstructed by a directory), forget_with must
        // fail closed BEFORE invoking run_forget.
        fs::remove_file(ja_dir.join(JA_LEARNED_FORGOTTEN)).unwrap();
        fs::create_dir_all(ja_dir.join(JA_LEARNED_FORGOTTEN)).unwrap();
        fs::write(
            &bad_snap,
            format!("{LEARNED_HEADER}せいか\t聖火\t1700000900\n"),
        )
        .unwrap();
        let mut destructive_called = false;
        let obstructed = forget_with(
            &ja_dir,
            &bridge_mozc,
            || {
                destructive_called = true;
                Ok(())
            },
            || panic!("reload must not run on watermark write error"),
        );
        assert!(obstructed.is_err());
        assert!(
            !destructive_called,
            "run_forget must not run when persisting watermarks fails"
        );
        assert!(
            bad_snap.is_file(),
            "snapshot must remain when watermark write fails"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn fail_closed_reads_bom_stripping_and_malformed_snapshots() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/ja-bom-failclosed-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(OTHERS_LEARNED)).unwrap();
        fs::create_dir_all(d.join(JA_LEARNED_DIR)).unwrap();

        // 1. UTF-8 BOM stripping works across all parsers and snapshot watermark readers.
        let bom_words = "\u{feff}せぶ\tSebType\t4\n";
        assert_eq!(parse_store_words(bom_words).len(), 1);
        let bom_tsv = format!("\u{feff}{JA_LEARNED_HEADER}きしゃ\t汽車\t2\t1700000100\t0\n");
        assert_eq!(parse_ja_learned_tsv(&bom_tsv).len(), 1);
        let bom_txt = format!("\u{feff}{LEARNED_HEADER}きしゃ\t汽車\t1700000200\n");
        assert_eq!(parse_mozc_learned_txt(&bom_txt).len(), 1);
        assert_eq!(latest_pick(bom_txt.as_bytes()), 1_700_000_200);
        let bom_forg = parse_ja_forgotten("\u{feff}1700000050\nphone\t1700000060\n");
        assert_eq!(bom_forg.here, 1_700_000_050);
        assert_eq!(bom_forg.devices.get("phone"), Some(&1_700_000_060));

        let txt_snap = d.join(OTHERS_LEARNED).join("phone.txt");
        let tsv_snap = d.join(JA_LEARNED_DIR).join("tablet.tsv");
        fs::write(&txt_snap, &bom_txt).unwrap();
        fs::write(&tsv_snap, &bom_tsv).unwrap();
        let wms = read_snapshot_watermarks(&[txt_snap.clone(), tsv_snap.clone()]).unwrap();
        assert_eq!(wms.get("phone"), Some(&1_700_000_200));
        assert_eq!(wms.get("tablet"), Some(&1_700_000_100));

        // 2. Malformed non-empty snapshot files fail closed instead of returning watermark 0.
        fs::write(&txt_snap, "not a valid header\n").unwrap();
        assert!(read_snapshot_watermarks(std::slice::from_ref(&txt_snap)).is_err());
        fs::write(&txt_snap, format!("{LEARNED_HEADER}bad_row_no_tabs\n")).unwrap();
        assert!(read_snapshot_watermarks(std::slice::from_ref(&txt_snap)).is_err());
        fs::write(&tsv_snap, "garbage tsv\n").unwrap();
        assert!(read_snapshot_watermarks(std::slice::from_ref(&tsv_snap)).is_err());
        fs::write(
            &tsv_snap,
            format!("{JA_LEARNED_HEADER}きしゃ\t汽車\tnotanint\t1700000100\n"),
        )
        .unwrap();
        assert!(read_snapshot_watermarks(std::slice::from_ref(&tsv_snap)).is_err());
        fs::remove_file(&txt_snap).unwrap();
        fs::remove_file(&tsv_snap).unwrap();

        // 3. Invalid UTF-8 in ja_my_words.tsv and ja_learned.{tsv,wal} propagates errors (fail-closed).
        fs::write(d.join(JA_MY_WORDS), [0xffu8, 0xfe]).unwrap();
        assert!(try_store_words(&d).is_err());
        assert!(add_store_word(&d, Word::default()).is_err());
        fs::remove_file(d.join(JA_MY_WORDS)).unwrap();
        assert!(try_store_words(&d).unwrap().is_empty());

        fs::write(d.join(JA_LEARNED_TSV), [0xffu8, 0xfe]).unwrap();
        assert!(try_read_store_learned(&d).is_err());
        assert!(export_learned_as_mozc_txt(&d).is_err());
        assert!(store_learned_count(&d, &[]).is_err());
        assert!(forget_store(&d).is_err());
        fs::remove_file(d.join(JA_LEARNED_TSV)).unwrap();

        fs::write(d.join(JA_LEARNED_WAL), [0xffu8, 0xfe]).unwrap();
        assert!(try_read_store_learned(&d).is_err());
        assert!(export_learned_as_mozc_txt(&d).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn windows_legacy_mozc_dir_prefers_locallow_then_localappdata() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/win-mozc-dir-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        let low = d.join("LocalLow").join("Mozc");
        let local = d.join("Local").join("Mozc");

        // Neither exists -> defaults to LocalLow\Mozc
        assert_eq!(legacy_mozc_dir_in(&low, &local), low);

        // Empty LocalLow dir + populated Local dir -> picks Local\Mozc
        fs::create_dir_all(&low).unwrap();
        fs::create_dir_all(&local).unwrap();
        fs::write(local.join("config1.db"), b"").unwrap();
        assert_eq!(legacy_mozc_dir_in(&low, &local), local);

        // Once LocalLow has user data, LocalLow\Mozc wins (matching windows/src/server.cpp)
        fs::write(low.join("user_dictionary.db"), b"").unwrap();
        assert_eq!(legacy_mozc_dir_in(&low, &local), low);
        fs::remove_dir_all(&d).unwrap();
    }
}
