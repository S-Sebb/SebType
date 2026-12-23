//! User dictionary ("My words" and imported TSV/CSV/Shift-JIS/UTF-16/Mozc protobuf) parsing and
//! loading for [`JaStore`]. Apache-2.0, SebType.

use std::fs;
use std::path::{Path, PathBuf};

use sebtype_core::storage::{parse_i32_strict, read_file_bytes};

use crate::dict::{append_utf8, katakana_to_hiragana};

use super::{JaStore, JaUserWord, MozcProtoDict, POS_NOUN, POS_SUPPRESSION_WORD};

fn trim_view(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'))
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut fields = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut field = String::new();
        if bytes[i] == b'"' {
            i += 1;
            let mut start = i;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    field.push_str(&line[start..i]);
                    if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        field.push('"');
                        i += 2;
                        start = i;
                    } else {
                        i += 1;
                        start = i;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if start < i && i <= bytes.len() {
                field.push_str(&line[start..i]);
            }
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
        } else if let Some(rel) = line[i..].find(',') {
            field.push_str(&line[i..i + rel]);
            i += rel + 1;
        } else {
            field.push_str(&line[i..]);
            i = bytes.len();
        }
        fields.push(field);
    }
    fields
}

// --- Encoding detection and decoding for external Japanese user dictionaries ---

fn decode_utf16(raw: &[u8], big_endian: bool) -> String {
    let mut units = Vec::with_capacity(raw.len() / 2);
    let mut i = 0usize;
    while i + 1 < raw.len() {
        let u = if big_endian {
            u16::from_be_bytes([raw[i], raw[i + 1]])
        } else {
            u16::from_le_bytes([raw[i], raw[i + 1]])
        };
        units.push(u);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn decode_shift_jis_fallback(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    let mut i = 0usize;
    while i < raw.len() {
        let b1 = raw[i];
        if b1 < 0x80 {
            out.push(b1 as char);
            i += 1;
        } else if (0xA1..=0xDF).contains(&b1) {
            append_utf8(0xFF61u32 + (b1 - 0xA1) as u32, &mut out);
            i += 1;
        } else if i + 1 < raw.len() {
            let b2 = raw[i + 1];
            if b1 == 0x82 && (0x9F..=0xF1).contains(&b2) {
                append_utf8(0x3041u32 + (b2 - 0x9F) as u32, &mut out);
            } else if b1 == 0x83 && (0x40..=0x96).contains(&b2) && b2 != 0x7F {
                let idx = if b2 < 0x7F {
                    (b2 - 0x40) as u32
                } else {
                    (b2 - 0x41) as u32
                };
                append_utf8(0x30A1u32 + idx, &mut out);
            } else {
                out.push('\u{FFFD}');
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn decode_shift_jis_to_utf8(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                dw_flags: u32,
                lp_multi_byte_str: *const u8,
                cb_multi_byte: i32,
                lp_wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        if let Ok(len_i32) = i32::try_from(raw.len()) {
            // SAFETY: `raw` is a valid byte slice of length `len_i32`; passing null output queries
            // the required UTF-16 code-unit length without writing memory.
            let wlen = unsafe {
                MultiByteToWideChar(932, 0, raw.as_ptr(), len_i32, std::ptr::null_mut(), 0)
            };
            if wlen > 0 {
                let mut ws = vec![0u16; wlen as usize];
                // SAFETY: `ws` has capacity `wlen` `u16` elements matching the queried size.
                let wrote = unsafe {
                    MultiByteToWideChar(932, 0, raw.as_ptr(), len_i32, ws.as_mut_ptr(), wlen)
                };
                if wrote > 0 {
                    ws.truncate(wrote as usize);
                    return String::from_utf16_lossy(&ws);
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::ffi::{c_char, c_int, c_void, CStr};

        #[cfg_attr(target_os = "macos", link(name = "iconv"))]
        extern "C" {
            fn iconv_open(tocode: *const c_char, fromcode: *const c_char) -> *mut c_void;
            fn iconv(
                cd: *mut c_void,
                inbuf: *mut *mut c_char,
                inbytesleft: *mut usize,
                outbuf: *mut *mut c_char,
                outbytesleft: *mut usize,
            ) -> usize;
            fn iconv_close(cd: *mut c_void) -> c_int;
        }

        let invalid = usize::MAX as *mut c_void;
        let to_ignore = CStr::from_bytes_with_nul(b"UTF-8//IGNORE\0").unwrap();
        let to_plain = CStr::from_bytes_with_nul(b"UTF-8\0").unwrap();
        let from_cp932 = CStr::from_bytes_with_nul(b"CP932\0").unwrap();
        let from_sjis = CStr::from_bytes_with_nul(b"SHIFT_JIS\0").unwrap();

        // SAFETY: Both CStr pointers are NUL-terminated static strings.
        let mut cd = unsafe { iconv_open(to_ignore.as_ptr(), from_cp932.as_ptr()) };
        if cd == invalid {
            // SAFETY: Both CStr pointers are NUL-terminated static strings.
            cd = unsafe { iconv_open(to_plain.as_ptr(), from_sjis.as_ptr()) };
        }
        if cd != invalid {
            let mut out = vec![0u8; raw.len().saturating_mul(3).saturating_add(16)];
            let mut in_ptr = raw.as_ptr() as *mut c_char;
            let mut in_left = raw.len();
            let mut out_offset = 0usize;

            while in_left > 0 {
                // SAFETY: `out_offset <= out.len()`, so `out.as_mut_ptr().add(out_offset)` is in bounds.
                let mut out_ptr = unsafe { out.as_mut_ptr().add(out_offset) as *mut c_char };
                let mut out_left = out.len() - out_offset;
                // SAFETY: `cd` is a valid iconv descriptor; `in_ptr` reads at most `in_left` bytes
                // from `raw`, and `out_ptr` writes at most `out_left` bytes into `out`.
                let r = unsafe {
                    iconv(
                        cd,
                        &mut in_ptr,
                        &mut in_left,
                        &mut out_ptr,
                        &mut out_left,
                    )
                };
                out_offset = out.len() - out_left;
                if r == usize::MAX {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    // E2BIG is 7 on Linux/macOS/BSD
                    if err == 7 || out_left < 8 {
                        let new_len = out.len().saturating_mul(2).max(out_offset + 64);
                        out.resize(new_len, 0);
                        continue;
                    }
                    // SAFETY: `in_left > 0`, so advancing by 1 stays within `raw`.
                    in_ptr = unsafe { in_ptr.add(1) };
                    in_left -= 1;
                }
            }
            // SAFETY: `cd` was opened above and is closed once here.
            unsafe {
                iconv_close(cd);
            }
            out.truncate(out_offset);
            return String::from_utf8_lossy(&out).into_owned();
        }
    }
    decode_shift_jis_fallback(raw)
}

fn normalize_user_dict_encoding(raw: &[u8]) -> String {
    // 1. UTF-8 BOM
    if let Some(rest) = raw.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // 2. UTF-16 LE BOM
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        return decode_utf16(&raw[2..], false);
    }
    // 3. UTF-16 BE BOM
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        return decode_utf16(&raw[2..], true);
    }
    // 4. BOM-less UTF-16 heuristic
    let probe = raw.len().min(256);
    let mut odd_nulls = 0usize;
    let mut even_nulls = 0usize;
    for (i, &b) in raw[..probe].iter().enumerate() {
        if b == 0 {
            if (i & 1) != 0 {
                odd_nulls += 1;
            } else {
                even_nulls += 1;
            }
        }
    }
    if odd_nulls >= 4 && even_nulls == 0 {
        return decode_utf16(raw, false);
    }
    if even_nulls >= 4 && odd_nulls == 0 {
        return decode_utf16(raw, true);
    }
    // 5. Valid UTF-8
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_owned();
    }
    // 6. Legacy Shift-JIS / CP932
    decode_shift_jis_to_utf8(raw)
}

// --- Zero-dependency Protobuf wire reader ---

struct ProtoField<'a> {
    number: u32,
    wire_type: u8,
    varint: u64,
    bytes: &'a [u8],
}

fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut n = 0u64;
    let mut shift = 0u32;
    while *i < b.len() {
        let c = b[*i];
        *i += 1;
        n |= ((c & 0x7F) as u64) << shift;
        if (c & 0x80) == 0 {
            return Some(n);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn parse_proto_fields(b: &[u8]) -> Option<Vec<ProtoField<'_>>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let key = read_varint(b, &mut i)?;
        let number = (key >> 3) as u32;
        let wire_type = (key & 7) as u8;
        let mut varint = 0u64;
        let mut bytes: &[u8] = &[];
        match wire_type {
            0 => {
                varint = read_varint(b, &mut i)?;
            }
            1 => {
                if i + 8 > b.len() {
                    return None;
                }
                i += 8;
            }
            2 => {
                let len = read_varint(b, &mut i)?;
                let len = usize::try_from(len).ok()?;
                if len > b.len() - i {
                    return None;
                }
                bytes = &b[i..i + len];
                i += len;
            }
            5 => {
                if i + 4 > b.len() {
                    return None;
                }
                i += 4;
            }
            _ => return None,
        }
        out.push(ProtoField {
            number,
            wire_type,
            varint,
            bytes,
        });
    }
    Some(out)
}

impl JaStore {
    pub fn parse_pos_type(pos_text: &str) -> u16 {
        let pos_text = trim_view(pos_text);
        if pos_text.is_empty() {
            return POS_NOUN;
        }
        if let Some(num) = parse_i32_strict(pos_text) {
            if (0..=44).contains(&num) {
                return num as u16;
            }
        }
        match pos_text {
            // Japanese Mozc / MS-IME / ATOK / Kotoeri labels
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
            "動詞ワ行五段" => 25,
            "動詞カ行五段" => 26,
            "動詞サ行五段" => 27,
            "動詞タ行五段" => 28,
            "動詞ナ行五段" => 29,
            "動詞マ行五段" => 30,
            "動詞ラ行五段" => 31,
            "動詞ガ行五段" => 32,
            "動詞バ行五段" => 33,
            "動詞ハ行四段" => 34,
            "動詞一段" => 35,
            "動詞カ変" => 36,
            "動詞サ変" => 37,
            "動詞ザ変" => 38,
            "動詞ラ変" => 39,
            "形容詞" | "ADJECTIVE" => 40,
            "終助詞" | "SENTENCE_ENDING_PARTICLE" => 41,
            "句読点" | "PUNCTUATION" => 42,
            "独立語" | "FREE_STANDING_WORD" => 43,
            "抑制単語" | "SUPPRESSION_WORD" => 44,
            _ => {
                if pos_text.contains("抑制") {
                    POS_SUPPRESSION_WORD
                } else if pos_text.contains("顔文字") {
                    15
                } else if pos_text.contains("人名") {
                    5
                } else if pos_text.contains("地名") {
                    9
                } else if pos_text.contains("組織") || pos_text.contains("団体") {
                    8
                } else if pos_text.contains("固有") {
                    4
                } else if pos_text.contains("短縮") {
                    2
                } else if pos_text.contains("副詞") {
                    16
                } else {
                    POS_NOUN
                }
            }
        }
    }

    pub fn parse_user_dict_text(raw_content: &str) -> Vec<JaUserWord> {
        Self::parse_user_dict_bytes(raw_content.as_bytes())
    }

    pub fn parse_user_dict_bytes(raw_content: &[u8]) -> Vec<JaUserWord> {
        let mut out = Vec::new();
        let decoded = normalize_user_dict_encoding(raw_content);
        for line in decoded.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with('!')
                || line.starts_with("//")
            {
                continue;
            }
            let (reading, surface, pos_str, comment) = if line.contains('\t') {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 2 {
                    continue;
                }
                (
                    trim_view(cols[0]).to_owned(),
                    trim_view(cols[1]).to_owned(),
                    cols.get(2).map_or_else(String::new, |s| trim_view(s).to_owned()),
                    cols.get(3).map_or_else(String::new, |s| trim_view(s).to_owned()),
                )
            } else if line.contains(',') {
                let cols = parse_csv_line(line);
                if cols.len() < 2 {
                    continue;
                }
                (
                    trim_view(&cols[0]).to_owned(),
                    trim_view(&cols[1]).to_owned(),
                    cols.get(2).map_or_else(String::new, |s| trim_view(s).to_owned()),
                    cols.get(3).map_or_else(String::new, |s| trim_view(s).to_owned()),
                )
            } else {
                continue;
            };
            if reading.is_empty() || surface.is_empty() {
                continue;
            }
            out.push(JaUserWord {
                reading: katakana_to_hiragana(&reading),
                surface,
                pos_type: Self::parse_pos_type(&pos_str),
                comment,
                my_word: false,
            });
        }
        out
    }

    pub fn parse_mozc_user_dictionary_db(bytes: &[u8]) -> Vec<MozcProtoDict> {
        let mut result = Vec::new();
        let Some(root_fields) = parse_proto_fields(bytes) else {
            return result;
        };
        for rf in root_fields {
            if rf.number != 2 || rf.wire_type != 2 {
                continue;
            }
            let Some(dict_fields) = parse_proto_fields(rf.bytes) else {
                continue;
            };
            let mut dict = MozcProtoDict::default();
            for df in dict_fields {
                if df.number == 3 && df.wire_type == 2 {
                    dict.name = String::from_utf8_lossy(df.bytes).into_owned();
                } else if df.number == 4 && df.wire_type == 2 {
                    let Some(entry_fields) = parse_proto_fields(df.bytes) else {
                        continue;
                    };
                    let mut w = JaUserWord::default();
                    for ef in entry_fields {
                        if ef.number == 1 && ef.wire_type == 2 {
                            w.reading = katakana_to_hiragana(&String::from_utf8_lossy(ef.bytes));
                        } else if ef.number == 2 && ef.wire_type == 2 {
                            w.surface = String::from_utf8_lossy(ef.bytes).into_owned();
                        } else if ef.number == 4 && ef.wire_type == 2 {
                            w.comment = String::from_utf8_lossy(ef.bytes).into_owned();
                        } else if ef.number == 5 && ef.wire_type == 0 && ef.varint <= 44 {
                            w.pos_type = ef.varint as u16;
                        }
                    }
                    if !w.reading.is_empty() && !w.surface.is_empty() {
                        dict.entries.push(w);
                    }
                }
            }
            result.push(dict);
        }
        result
    }

    pub fn parse_mozc_config_half_width_space(bytes: &[u8]) -> Option<bool> {
        let fields = parse_proto_fields(bytes)?;
        let mut res = None;
        for f in fields {
            if f.number == 47 && f.wire_type == 0 {
                res = Some(f.varint == 2);
            }
        }
        res
    }

    pub(super) fn load_user_word_files(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = Path::new(&self.user_dir);

        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_my_words.tsv")) {
            for mut w in Self::parse_user_dict_bytes(&buf) {
                w.my_word = true;
                self.user_words.push(w);
            }
        }

        let imp_dir = udir.join("ja_imported");
        if imp_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&imp_dir) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|de| de.path())
                    .filter(|p| p.is_file())
                    .collect();
                files.sort();
                for fp in files {
                    let Ok(Some(ibuf)) = read_file_bytes(&fp) else {
                        continue;
                    };
                    for mut w in Self::parse_user_dict_bytes(&ibuf) {
                        w.my_word = false;
                        self.user_words.push(w);
                    }
                }
            }
        }
    }
}
