//! Python-compatible formatting, rounding, CSV, JSON output, repo-root lookup, and MT19937 PRNG helpers.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Rounds `x` to `ndigits` decimal places using round-half-to-even, matching Python 3's `round(x, ndigits)`.
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let s = format!("{:.*}", ndigits, x);
    let r = s.parse::<f64>().unwrap_or(x);
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// Rounds `x` to the nearest integer using round-half-to-even, matching Python 3's `round(x)`.
pub fn py_round_i64(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// Formats `f64` matching Python's `str(float)` (e.g., `50.0` instead of `50`).
pub fn py_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "-inf".to_owned()
        } else {
            "inf".to_owned()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    if v.fract() == 0.0 && v.abs() < 1e16 {
        format!("{:.1}", v)
    } else {
        format!("{}", v)
    }
}

/// Formats `f64` matching Python's `f"{v:g}"` (6 significant digits, general format).
pub fn py_fmt_g(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "-inf".to_owned()
        } else {
            "inf".to_owned()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    let neg = v.is_sign_negative();
    let av = v.abs();
    // Format in scientific notation with 5 fractional digits (6 significant digits total).
    let sci = format!("{:.5e}", av);
    let (mant, exp_str) = sci.split_once('e').unwrap();
    let exp: i32 = exp_str.parse().unwrap();
    let digits: String = mant.chars().filter(|&c| c != '.').collect(); // 6 digits
    let trimmed = digits.trim_end_matches('0');
    let sig = if trimmed.is_empty() { "0" } else { trimmed };

    let body = if (-4..6).contains(&exp) {
        if exp < 0 {
            let zeros = (-exp - 1) as usize;
            format!("0.{}{}", "0".repeat(zeros), sig)
        } else {
            let int_len = (exp + 1) as usize;
            if int_len >= sig.len() {
                format!("{}{}", sig, "0".repeat(int_len - sig.len()))
            } else {
                format!("{}.{}", &sig[..int_len], &sig[int_len..])
            }
        }
    } else {
        let sign_ch = if exp < 0 { '-' } else { '+' };
        let abs_exp = exp.unsigned_abs();
        let mant_out = if sig.len() == 1 {
            sig.to_owned()
        } else {
            format!("{}.{}", &sig[..1], &sig[1..])
        };
        format!("{}e{}{:02}", mant_out, sign_ch, abs_exp)
    };
    if neg {
        format!("-{}", body)
    } else {
        body
    }
}

/// Formats an unsigned integer with comma thousands separators (`1,000`), matching Python `f"{n:,}"`.
pub fn fmt_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let rem = s.len() - i;
        if i > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats a string matching Python's `repr(s)` for ASCII/UTF-8 text.
pub fn py_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(quote);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python `statistics.median` on a non-empty slice (sorts a copy).
pub fn median(xs: &[f64]) -> f64 {
    assert!(!xs.is_empty(), "median of empty slice");
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// Parses RFC-4180 CSV into `(headers, rows)` where each row is a `BTreeMap<String, String>` (matching `csv.DictReader`).
pub fn parse_csv_dicts(text: &str) -> Vec<BTreeMap<String, String>> {
    let records = parse_csv_records(text);
    let Some(header) = records.first() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(records.len().saturating_sub(1));
    for rec in &records[1..] {
        if rec.is_empty() || (rec.len() == 1 && rec[0].is_empty() && header.len() > 1) {
            continue;
        }
        let mut row = BTreeMap::new();
        for (i, col) in header.iter().enumerate() {
            let val = rec.get(i).cloned().unwrap_or_default();
            row.insert(col.clone(), val);
        }
        out.push(row);
    }
    out
}

pub fn parse_csv_records(text: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut at_field_start = true;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && at_field_start {
            in_quotes = true;
            at_field_start = false;
        } else if ch == ',' {
            row.push(std::mem::take(&mut field));
            at_field_start = true;
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            records.push(std::mem::take(&mut row));
            at_field_start = true;
        } else if ch == '\n' {
            row.push(std::mem::take(&mut field));
            records.push(std::mem::take(&mut row));
            at_field_start = true;
        } else {
            field.push(ch);
            at_field_start = false;
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        records.push(row);
    }
    records
}

/// Insertion-order-preserving JSON value that formats identically to Python's
/// `json.dumps(v, ensure_ascii=False, indent=1)` (or sorted when built from `BTreeMap`).
#[derive(Debug, Clone)]
pub enum JsonOut {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<JsonOut>),
    Obj(Vec<(String, JsonOut)>),
}

impl JsonOut {
    pub fn obj() -> Vec<(String, JsonOut)> {
        Vec::new()
    }

    pub fn to_python_json(&self, sort_keys: bool, ensure_ascii: bool) -> String {
        let mut out = String::new();
        self.write_fmt(&mut out, 0, sort_keys, ensure_ascii);
        out
    }

    fn write_fmt(&self, out: &mut String, depth: usize, sort_keys: bool, ensure_ascii: bool) {
        match self {
            JsonOut::Null => out.push_str("null"),
            JsonOut::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonOut::Int(i) => {
                let _ = write!(out, "{}", i);
            }
            JsonOut::Float(f) => out.push_str(&py_float(*f)),
            JsonOut::Str(s) => write_json_str(out, s, ensure_ascii),
            JsonOut::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                let child = depth + 1;
                for (i, item) in items.iter().enumerate() {
                    for _ in 0..child {
                        out.push(' ');
                    }
                    item.write_fmt(out, child, sort_keys, ensure_ascii);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                for _ in 0..depth {
                    out.push(' ');
                }
                out.push(']');
            }
            JsonOut::Obj(entries) => {
                if entries.is_empty() {
                    out.push_str("{}");
                    return;
                }
                let mut order: Vec<usize> = (0..entries.len()).collect();
                if sort_keys {
                    order.sort_by(|&a, &b| entries[a].0.cmp(&entries[b].0));
                }
                out.push_str("{\n");
                let child = depth + 1;
                for (pos, &idx) in order.iter().enumerate() {
                    let (k, v) = &entries[idx];
                    for _ in 0..child {
                        out.push(' ');
                    }
                    write_json_str(out, k, ensure_ascii);
                    out.push_str(": ");
                    v.write_fmt(out, child, sort_keys, ensure_ascii);
                    if pos + 1 < order.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                for _ in 0..depth {
                    out.push(' ');
                }
                out.push('}');
            }
        }
    }
}

fn write_json_str(out: &mut String, s: &str, ensure_ascii: bool) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ensure_ascii && !c.is_ascii() => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{:04x}", u);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Locates the SebType repository root (checking `SEBTYPE_REPO`, walking up from cwd, then exe, then `CARGO_MANIFEST_DIR`).
pub fn find_repo_root() -> PathBuf {
    if let Ok(p) = std::env::var("SEBTYPE_REPO") {
        let pb = PathBuf::from(p);
        if pb.join("android/test").is_dir() {
            return pb;
        }
    }
    let has_marker = |d: &Path| {
        d.join("android/test/chinese-lm/sets/manifest.tsv").is_file()
            || (d.join("Cargo.toml").is_file() && d.join("android/test").is_dir())
    };
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if has_marker(anc) {
                return anc.to_path_buf();
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if has_marker(anc) {
                return anc.to_path_buf();
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Exact port of CPython's MT19937 `random.Random(seed)` (`seed(int)`, `randrange(n)`, `choice`).
pub struct PyRandom {
    mt: [u32; 624],
    index: usize,
}

impl PyRandom {
    pub fn seed_u32(seed: u32) -> Self {
        let key = if seed == 0 {
            vec![0u32]
        } else {
            vec![seed]
        };
        Self::init_by_array(&key)
    }

    fn init_genrand(s: u32) -> Self {
        let mut mt = [0u32; 624];
        mt[0] = s;
        for mti in 1..624 {
            mt[mti] = 1812433253u32
                .wrapping_mul(mt[mti - 1] ^ (mt[mti - 1] >> 30))
                .wrapping_add(mti as u32);
        }
        Self { mt, index: 624 }
    }

    fn init_by_array(init_key: &[u32]) -> Self {
        let mut rng = Self::init_genrand(19650218);
        let mut i: usize = 1;
        let mut j: usize = 0;
        let mut k = 624.max(init_key.len());
        while k > 0 {
            rng.mt[i] = (rng.mt[i]
                ^ ((rng.mt[i - 1] ^ (rng.mt[i - 1] >> 30)).wrapping_mul(1664525)))
                .wrapping_add(init_key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                rng.mt[0] = rng.mt[623];
                i = 1;
            }
            if j >= init_key.len() {
                j = 0;
            }
            k -= 1;
        }
        for _ in 0..623 {
            rng.mt[i] = (rng.mt[i]
                ^ ((rng.mt[i - 1] ^ (rng.mt[i - 1] >> 30)).wrapping_mul(1566083941)))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                rng.mt[0] = rng.mt[623];
                i = 1;
            }
        }
        rng.mt[0] = 0x80000000;
        rng
    }

    pub fn genrand_u32(&mut self) -> u32 {
        const N: usize = 624;
        const M: usize = 397;
        const MATRIX_A: u32 = 0x9908b0df;
        const UPPER_MASK: u32 = 0x80000000;
        const LOWER_MASK: u32 = 0x7fffffff;

        if self.index >= N {
            for kk in 0..(N - M) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            for kk in (N - M)..(N - 1) {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] =
                    self.mt[kk + M - N] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            let y = (self.mt[N - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
            self.mt[N - 1] = self.mt[M - 1] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c5680;
        y ^= (y << 15) & 0xefc60000;
        y ^= y >> 18;
        y
    }

    pub fn getrandbits(&mut self, k: u32) -> u32 {
        assert!((1..=32).contains(&k));
        self.genrand_u32() >> (32 - k)
    }

    /// Matches CPython `Random._randbelow_with_getrandbits(n)` for `1 <= n <= u32::MAX`.
    pub fn randrange(&mut self, n: usize) -> usize {
        assert!(n > 0);
        if n == 1 {
            return 0;
        }
        let n32 = n as u32;
        let k = 32 - n32.leading_zeros();
        loop {
            let r = self.getrandbits(k);
            if r < n32 {
                return r as usize;
            }
        }
    }

    pub fn choice<'a, T>(&mut self, seq: &'a [T]) -> &'a T {
        let idx = self.randrange(seq.len());
        &seq[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_g_matches_python() {
        assert_eq!(py_fmt_g(0.0), "0");
        assert_eq!(py_fmt_g(3.305), "3.305");
        assert_eq!(py_fmt_g(3.0), "3");
        assert_eq!(py_fmt_g(22.4576271186), "22.4576");
        assert_eq!(py_fmt_g(166.572265625), "166.572");
        assert_eq!(py_fmt_g(127.0), "127");
        assert_eq!(py_fmt_g(0.0001), "0.0001");
        assert_eq!(py_fmt_g(0.00001), "1e-05");
        assert_eq!(py_fmt_g(1_000_000.0), "1e+06");
    }

    #[test]
    fn py_round_bankers() {
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(py_round(3.5, 0), 4.0);
        assert_eq!(py_round(100.0 * 6.0 / 7.0, 1), 85.7);
        assert_eq!(py_round_i64(0.95 * 9.0), 9);
        assert_eq!(py_round_i64(2.5), 2);
        assert_eq!(py_round_i64(3.5), 4);
    }

    #[test]
    fn py_repr_quotes() {
        assert_eq!(py_repr("abc"), "'abc'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr("a\nb"), "'a\\nb'");
    }

    #[test]
    fn fmt_commas_basic() {
        assert_eq!(fmt_commas(0), "0");
        assert_eq!(fmt_commas(999), "999");
        assert_eq!(fmt_commas(1000), "1,000");
        assert_eq!(fmt_commas(2701), "2,701");
        assert_eq!(fmt_commas(1_234_567), "1,234,567");
    }
}
