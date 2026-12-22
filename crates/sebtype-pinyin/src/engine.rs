// SebType core: 中文 Pinyin Engine implementation (`make_pinyin`). Pure Rust std, zero external deps. Apache-2.0, SebType.

use std::collections::HashSet;
use std::mem;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sebtype_core::{
    keysym, modifier, Candidate, Engine, Field, Key, Keys, Preedit, RecentContext, Segment,
    Settings,
};

use crate::dict::{is_han, PinyinDict};
use crate::lattice::{DecodedCandidate, LockedSyllable, NineKeySidebarEntry, PinyinLattice};
use crate::store::UserStore;

/// Configuration for creating a `PinyinEngine`.
#[derive(Clone, Debug, Default)]
pub struct PinyinPaths {
    /// Path to `zh.dict` (or APK path when `dict_length > 0`).
    pub dict_file: String,
    /// Android direct APK mmap offset.
    pub dict_offset: i64,
    /// `0`: whole file.
    pub dict_length: i64,
    /// Directory for `zh_learned.tsv`, `zh_my_words.tsv`, `zh_user_words.tsv`.
    pub user_dir: String,
    /// Phone Gaussian vs PC ANSI keyboard geometry.
    pub touch: bool,
}

fn digit_of(sym: u32) -> i32 {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        (sym - b'0' as u32) as i32
    } else if (keysym::KP_0..=keysym::KP_9).contains(&sym) {
        (sym - keysym::KP_0) as i32
    } else {
        -1
    }
}

fn is_committing_punct(sym: u32) -> bool {
    if !(0x21..=0x7e).contains(&sym) {
        return false;
    }
    let c = sym as u8;
    if c.is_ascii_alphanumeric() {
        return false;
    }
    !matches!(c, b'\'' | b'-' | b'=' | b'[' | b']')
}

fn zh_num(n: i32) -> String {
    const DIGITS: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    if n < 10 {
        return DIGITS[n.clamp(0, 9) as usize].to_owned();
    }
    if n < 20 {
        let mut out = "十".to_owned();
        if n % 10 != 0 {
            out.push_str(DIGITS[(n % 10) as usize]);
        }
        return out;
    }
    let mut out = format!("{}十", DIGITS[(n / 10).clamp(0, 9) as usize]);
    if n % 10 != 0 {
        out.push_str(DIGITS[(n % 10) as usize]);
    }
    out
}

fn zh_year(year: i32) -> String {
    const DIGITS: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let mut out = String::new();
    for b in year.to_string().bytes() {
        if b.is_ascii_digit() {
            out.push_str(DIGITS[(b - b'0') as usize]);
        }
    }
    out
}

fn ordinal_suffix(day: i32) -> &'static str {
    if (11..=13).contains(&day) {
        return "th";
    }
    match day % 10 {
        1 => "st",
        2 => "nd",
        3 => "rd",
        _ => "th",
    }
}

struct CalendarTime {
    epoch: i64,
    year: i32,
    month: i32, // 1..=12
    day: i32,   // 1..=31
    hour: i32,  // 0..=23
    min: i32,   // 0..=59
    sec: i32,   // 0..=59
    wday: i32,  // 0=Sun..=6=Sat
}

fn utc_calendar_from_epoch(epoch: i64) -> Option<CalendarTime> {
    if epoch < 0 {
        return None;
    }
    let days = epoch.div_euclid(86_400);
    let rem = epoch.rem_euclid(86_400);
    let hour = (rem / 3600) as i32;
    let min = ((rem % 3600) / 60) as i32;
    let sec = (rem % 60) as i32;
    let wday = (days + 4).rem_euclid(7) as i32;

    // Howard Hinnant civil_from_days algorithm
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as i32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as i32;
    if month <= 2 {
        year += 1;
    }
    if !(1970..=9999).contains(&year) {
        return None;
    }
    Some(CalendarTime {
        epoch,
        year: year as i32,
        month,
        day,
        hour,
        min,
        sec,
        wday,
    })
}

fn current_local_calendar() -> CalendarTime {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    #[cfg(unix)]
    {
        use std::ffi::c_int;
        #[cfg(target_pointer_width = "64")]
        type TimeT = i64;
        #[cfg(target_pointer_width = "32")]
        type TimeT = i32;

        #[repr(C)]
        struct Tm {
            tm_sec: c_int,
            tm_min: c_int,
            tm_hour: c_int,
            tm_mday: c_int,
            tm_mon: c_int,
            tm_year: c_int,
            tm_wday: c_int,
            tm_yday: c_int,
            tm_isdst: c_int,
            _pad: [usize; 4],
        }

        extern "C" {
            fn localtime_r(timep: *const TimeT, result: *mut Tm) -> *mut Tm;
        }

        let t = epoch as TimeT;
        let mut lt = std::mem::MaybeUninit::<Tm>::zeroed();
        let ptr = unsafe { localtime_r(&t, lt.as_mut_ptr()) };
        if !ptr.is_null() {
            let lt = unsafe { lt.assume_init() };
            return CalendarTime {
                epoch,
                year: lt.tm_year + 1900,
                month: lt.tm_mon + 1,
                day: lt.tm_mday,
                hour: lt.tm_hour,
                min: lt.tm_min,
                sec: lt.tm_sec,
                wday: lt.tm_wday.clamp(0, 6),
            };
        }
    }

    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }
        let mut st = std::mem::MaybeUninit::<SystemTimeWin>::zeroed();
        unsafe { GetLocalTime(st.as_mut_ptr()) };
        let st = unsafe { st.assume_init() };
        return CalendarTime {
            epoch,
            year: st.year as i32,
            month: st.month as i32,
            day: st.day as i32,
            hour: st.hour as i32,
            min: st.minute as i32,
            sec: st.second as i32,
            wday: (st.day_of_week as i32).clamp(0, 6),
        };
    }

    #[cfg(not(windows))]
    {
        utc_calendar_from_epoch(epoch).unwrap_or(CalendarTime {
            epoch,
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            min: 0,
            sec: 0,
            wday: 4,
        })
    }
}

fn date_time_candidates(code: &str) -> Vec<String> {
    if !matches!(code, "rq" | "sj" | "xq" | "dt" | "ts" | "rqzh" | "rqen") {
        return Vec::new();
    }
    let cal = std::env::var("SEBTYPE_PINYIN_FIXED_TIME")
        .ok()
        .and_then(|v| {
            if v.is_empty() || v.starts_with('+') {
                return None;
            }
            v.parse::<i64>().ok()
        })
        .and_then(utc_calendar_from_epoch)
        .unwrap_or_else(current_local_calendar);

    let y = cal.year;
    let mo = cal.month;
    let d = cal.day;
    let h = cal.hour;
    let m = cal.min;
    let s = cal.sec;
    let w = cal.wday.clamp(0, 6) as usize;

    match code {
        "rq" => vec![
            format!("{y:04}-{mo:02}-{d:02}"),
            format!("{y:04}年{mo}月{d}日"),
            format!("{y:04}/{mo:02}/{d:02}"),
            format!("{y:04}.{mo:02}.{d:02}"),
        ],
        "sj" => vec![format!("{h:02}:{m:02}"), format!("{h:02}:{m:02}:{s:02}")],
        "xq" => {
            const DAYS: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];
            vec![
                format!("星期{}", DAYS[w]),
                format!("礼拜{}", DAYS[w]),
                format!("周{}", DAYS[w]),
            ]
        }
        "dt" => vec![
            format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}"),
            format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}"),
            format!("{y:04}{mo:02}{d:02}{h:02}{m:02}{s:02}"),
        ],
        "ts" => vec![cal.epoch.to_string()],
        "rqzh" => vec![
            format!("{}年{}月{}日", zh_year(y), zh_num(mo), zh_num(d)),
            format!("{y:04}年{mo}月{d}日"),
        ],
        "rqen" => {
            const MONTHS: [&str; 12] = [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ];
            let mon = MONTHS[(mo - 1).clamp(0, 11) as usize];
            vec![
                format!("{mon} {d}{}, {y:04}", ordinal_suffix(d)),
                format!("{d} {mon} {y:04}"),
            ]
        }
        _ => Vec::new(),
    }
}

struct LockedSpan {
    _raw_start: usize,
    raw_end: usize,
    simplified_text: String,
    canonical_code: String,
}

pub struct PinyinEngine {
    dict: Arc<PinyinDict>,
    lattice: PinyinLattice,
    store: UserStore,

    plain: bool,
    latin: bool,
    caps_lock: bool,
    latin_before_caps: bool,
    traditional: bool,
    full_width_punct: bool,
    emoji: bool,
    learning: bool,
    keys: Keys,
    page_size: i32,

    double_quote_open: bool,
    single_quote_open: bool,
    last_committed_digit: bool,
    last_digit_sep: u8,

    raw_input: String,
    locked: Vec<LockedSpan>,
    locked_syls: Vec<LockedSyllable>,
    cursor_pos: usize,
    highlighted: i32,
    context_before: String,
    commit: String,

    cands: Vec<DecodedCandidate>,
    sidebar: Vec<NineKeySidebarEntry>,
    cands_built_for: i32,
}

impl PinyinEngine {
    pub fn new(paths: &PinyinPaths) -> Self {
        let mut dict = PinyinDict::new();
        if !paths.dict_file.is_empty() {
            dict.open_file(&paths.dict_file, paths.dict_offset, paths.dict_length);
        }
        Self::from_dict(Arc::new(dict), &paths.user_dir, paths.touch)
    }

    pub fn from_dict(dict: Arc<PinyinDict>, user_dir: &str, touch: bool) -> Self {
        let mut lattice = PinyinLattice::new();
        lattice.init(Arc::clone(&dict), touch);
        let mut store = UserStore::new();
        store.init(user_dir, Some(Arc::clone(&dict)), None);
        Self {
            dict,
            lattice,
            store,
            plain: false,
            latin: false,
            caps_lock: false,
            latin_before_caps: false,
            traditional: false,
            full_width_punct: true,
            emoji: true,
            learning: true,
            keys: Keys::Letters,
            page_size: 6,
            double_quote_open: false,
            single_quote_open: false,
            last_committed_digit: false,
            last_digit_sep: 0,
            raw_input: String::new(),
            locked: Vec::new(),
            locked_syls: Vec::new(),
            cursor_pos: 0,
            highlighted: 0,
            context_before: String::new(),
            commit: String::new(),
            cands: Vec::new(),
            sidebar: Vec::new(),
            cands_built_for: 0,
        }
    }

    #[inline]
    fn is_nine_key_char(b: u8) -> bool {
        (b'2'..=b'9').contains(&b) || b == b'\''
    }

    fn is_nine_key_session(&self) -> bool {
        self.keys == Keys::NineKey && self.raw_input.bytes().all(Self::is_nine_key_char)
    }

    fn active_start(&self) -> usize {
        self.locked.last().map_or(0, |sp| sp.raw_end)
    }

    fn active_input_view(&self) -> &str {
        let st = self.active_start();
        if st <= self.raw_input.len() {
            &self.raw_input[st..]
        } else {
            ""
        }
    }

    fn trim_locked_syls_after(&mut self, pos: usize) {
        while self.locked_syls.last().is_some_and(|ls| ls.next_pos > pos) {
            self.locked_syls.pop();
        }
    }

    fn insert_nine_key_separator(&mut self) {
        self.trim_locked_syls_after(self.cursor_pos);
        if self.cursor_pos <= self.active_start()
            || self.raw_input.as_bytes()[self.cursor_pos - 1] == b'\''
        {
            return;
        }
        self.raw_input.insert(self.cursor_pos, '\'');
        if let Some(last) = self.locked_syls.last_mut() {
            if last.next_pos == self.cursor_pos {
                last.next_pos = self.cursor_pos + 1;
            }
        }
        self.cursor_pos += 1;
        self.highlighted = 0;
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.cands.clear();
        self.sidebar.clear();
        self.cands_built_for = 0;
    }

    fn append_context(&mut self, simp: &str) {
        if self.plain || simp.is_empty() {
            return;
        }
        self.context_before.push_str(simp);
        if self.context_before.len() > 64 {
            self.context_before = RecentContext::utf8_tail(&self.context_before, 64);
        }
    }

    fn resolve_prev_word_id(&self) -> u32 {
        if self.plain || !self.dict.valid() {
            return u32::MAX;
        }
        if self.locked.is_empty() {
            return self.dict.resolve_trailing_word_id(&self.context_before);
        }
        let mut ctx = self.context_before.clone();
        for sp in &self.locked {
            ctx.push_str(&sp.simplified_text);
        }
        self.dict.resolve_trailing_word_id(&ctx)
    }

    fn ensure_candidates(&mut self, want: i32) {
        if !self.composing() || want <= 0 {
            return;
        }
        if self.cands_built_for >= want {
            return;
        }
        // Floor at 42 so Chinese::changed() (preedit + scored + contextual homophone fetch) and Android/PC's
        // initial 32+1 candidate window (plus up to 9 deferred model items) share a single lattice decode per keystroke.
        let target = want.max((self.page_size * 2).max(42));
        let prev_word_id = self.resolve_prev_word_id();
        if self.is_nine_key_session() {
            let base = self.active_start();
            let raw_len = self.raw_input.len();
            let rel_locked: Vec<LockedSyllable> = self
                .locked_syls
                .iter()
                .filter(|ls| ls.raw_start >= base && ls.raw_end <= raw_len)
                .map(|ls| LockedSyllable {
                    raw_start: ls.raw_start - base,
                    raw_end: ls.raw_end - base,
                    next_pos: ls.next_pos.min(raw_len) - base,
                    syl_id: ls.syl_id,
                    init_id: ls.init_id,
                    text: ls.text.clone(),
                    is_prefix: ls.is_prefix,
                })
                .collect();
            let active = self.active_input_view().to_owned();
            let mut res = self.lattice.decode_nine_key(
                &active,
                &rel_locked,
                Some(&self.store),
                target,
                self.emoji,
                prev_word_id,
            );
            for e in &mut res.sidebar {
                e.raw_start += base;
                e.raw_end += base;
                e.next_pos += base;
            }
            self.cands = res.candidates;
            self.sidebar = res.sidebar;
            self.cands_built_for = if (self.cands.len() as i32) < target {
                i32::MAX
            } else {
                target
            };
            return;
        }
        self.sidebar.clear();
        let active = self.active_input_view().to_owned();
        self.cands =
            self.lattice
                .decode(&active, Some(&self.store), target, self.emoji, prev_word_id);
        let exhausted = (self.cands.len() as i32) < target;

        if self.locked.is_empty() {
            let dt = date_time_candidates(&active);
            if !dt.is_empty() {
                let insert_base = if !self.cands.is_empty() && self.cands[0].exact_full {
                    1
                } else {
                    0
                };
                let mut at = insert_base.min(self.cands.len());
                for s in dt {
                    self.cands.insert(
                        at,
                        DecodedCandidate {
                            text: s,
                            preedit: active.clone(),
                            raw_end: active.len(),
                            ..Default::default()
                        },
                    );
                    at += 1;
                }
            }
        }
        self.cands_built_for = if exhausted { i32::MAX } else { target };
    }

    fn to_public_candidate(&self, c: &DecodedCandidate, is_first: bool) -> Candidate {
        Candidate {
            text: if self.traditional {
                self.dict.to_traditional(&c.text)
            } else {
                c.text.clone()
            },
            comment: c.comment.clone(),
            learned: is_first && c.learned,
            sentence: c.sentence,
            partial: c.raw_end < self.active_input_view().len(),
        }
    }

    fn preedit_with_candidate(&mut self, index: i32) -> Preedit {
        let mut p = Preedit::default();
        if !self.composing() {
            return p;
        }
        let mut locked_text = String::new();
        for sp in &self.locked {
            locked_text.push_str(&sp.simplified_text);
        }
        if self.traditional && !locked_text.is_empty() {
            locked_text = self.dict.to_traditional(&locked_text);
        }
        if !locked_text.is_empty() {
            p.segments
                .push(Segment::new(locked_text.clone(), true, false));
        }

        let active = self.active_input_view().to_owned();
        let mut shown = active.clone();
        if !active.is_empty() {
            let want = if index >= 0 { index + 1 } else { 1 };
            self.ensure_candidates(want);
            if index >= 0
                && (index as usize) < self.cands.len()
                && !self.cands[index as usize].preedit.is_empty()
                && self.cands[index as usize].raw_end == active.len()
            {
                shown = self.cands[index as usize].preedit.clone();
            } else if !self.cands.is_empty()
                && !self.cands[0].preedit.is_empty()
                && self.cands[0].raw_end == active.len()
            {
                shown = self.cands[0].preedit.clone();
            }
            if self.is_nine_key_session()
                && active.ends_with('\'')
                && !shown.is_empty()
                && !shown.ends_with('\'')
            {
                shown.push('\'');
            }
            p.segments.push(Segment::new(shown.clone(), true, true));
        }

        if self.cursor_pos >= self.raw_input.len() {
            p.cursor = 0;
        } else if self.is_nine_key_session() {
            let target_raw = self.cursor_pos.saturating_sub(self.active_start());
            let target_digits = active
                .bytes()
                .take(target_raw)
                .filter(|&b| b != b'\'')
                .count();
            let sb = shown.as_bytes();
            let mut raw_seen = 0usize;
            let mut pre_off = 0usize;
            while pre_off < sb.len() && raw_seen < target_digits {
                if sb[pre_off] == b' ' || sb[pre_off] == b'\'' {
                    pre_off += 1;
                    continue;
                }
                pre_off += 1;
                raw_seen += 1;
            }
            p.cursor = (locked_text.len() + pre_off) as i32;
        } else {
            let target_raw = self.cursor_pos.saturating_sub(self.active_start());
            let sb = shown.as_bytes();
            let mut raw_seen = 0usize;
            let mut pre_off = 0usize;
            while pre_off < sb.len() && raw_seen < target_raw {
                if sb[pre_off] == b' ' {
                    pre_off += 1;
                    continue;
                }
                pre_off += 1;
                raw_seen += 1;
            }
            p.cursor = (locked_text.len() + pre_off) as i32;
        }
        p
    }

    fn select_character(&mut self, first: bool) {
        self.ensure_candidates(self.highlighted + 1);
        if self.highlighted < 0 || (self.highlighted as usize) >= self.cands.len() {
            return;
        }
        let mut prefix_simp = String::new();
        for sp in &self.locked {
            prefix_simp.push_str(&sp.simplified_text);
        }
        let cand_text = self.cands[self.highlighted as usize].text.clone();
        if let Some(ch) = if first {
            cand_text.chars().next()
        } else {
            cand_text.chars().next_back()
        } {
            let mut ctx_add = prefix_simp.clone();
            ctx_add.push(ch);
            self.append_context(&ctx_add);
        }
        let prefix = if self.traditional && !prefix_simp.is_empty() {
            self.dict.to_traditional(&prefix_simp)
        } else {
            prefix_simp
        };
        let text = if self.traditional {
            self.dict.to_traditional(&cand_text)
        } else {
            cand_text
        };
        let Some(ch) = (if first {
            text.chars().next()
        } else {
            text.chars().next_back()
        }) else {
            return;
        };
        self.commit.push_str(&prefix);
        self.commit.push(ch);
        self.clear();
    }

    fn move_cursor_step(&mut self, right: bool, by_syllable: bool) {
        let min_pos = self.active_start();
        let max_pos = self.raw_input.len();
        if !by_syllable {
            if right && self.cursor_pos < max_pos {
                self.cursor_pos += 1;
            } else if !right && self.cursor_pos > min_pos {
                self.cursor_pos -= 1;
            }
            return;
        }
        self.ensure_candidates(1);
        let mut stops = vec![min_pos];
        if !self.cands.is_empty() && !self.cands[0].preedit.is_empty() {
            let mut cur = min_pos;
            let raw_b = self.raw_input.as_bytes();
            for tok in self.cands[0].preedit.split(|c| c == ' ' || c == '\'') {
                if !tok.is_empty() {
                    cur = max_pos.min(cur + tok.len());
                    while cur < max_pos && raw_b[cur] == b'\'' {
                        cur += 1;
                    }
                    if cur > *stops.last().unwrap() {
                        stops.push(cur);
                    }
                }
            }
        }
        if *stops.last().unwrap() < max_pos {
            stops.push(max_pos);
        }
        if right {
            for p in stops {
                if p > self.cursor_pos {
                    self.cursor_pos = p;
                    return;
                }
            }
        } else {
            for p in stops.into_iter().rev() {
                if p < self.cursor_pos {
                    self.cursor_pos = p;
                    return;
                }
            }
        }
    }

    fn handle_punctuation(&mut self, ch: u8) -> bool {
        if !self.full_width_punct {
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        if matches!(ch, b',' | b'.' | b':') {
            if self.last_committed_digit {
                self.commit.push(ch as char);
                self.last_committed_digit = false;
                self.last_digit_sep = ch;
                return true;
            }
            if self.last_digit_sep == ch {
                self.last_digit_sep = 0;
                self.commit.push_str(match ch {
                    b',' => "，",
                    b'.' => "。",
                    _ => "：",
                });
                return true;
            }
        }
        self.last_committed_digit = false;
        self.last_digit_sep = 0;

        let punct = match ch {
            b',' => "，",
            b'.' => "。",
            b';' => "；",
            b':' => "：",
            b'?' => "？",
            b'!' => "！",
            b'(' => "（",
            b')' => "）",
            b'<' => "《",
            b'>' => "》",
            b'[' => "【",
            b']' => "】",
            b'\\' => "、",
            b'^' => "……",
            b'_' => "——",
            b'$' => "￥",
            b'~' => "～",
            b'"' => {
                let q = if self.double_quote_open { "”" } else { "“" };
                self.double_quote_open = !self.double_quote_open;
                q
            }
            b'\'' => {
                let q = if self.single_quote_open { "’" } else { "‘" };
                self.single_quote_open = !self.single_quote_open;
                q
            }
            _ => return false,
        };
        self.commit.push_str(punct);
        self.append_context(punct);
        true
    }
}

impl Engine for PinyinEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        if k.sym == keysym::CAPS_LOCK {
            if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0 {
                let next_caps = (k.mods & modifier::LOCK) == 0;
                if !self.caps_lock && next_caps {
                    self.latin_before_caps = self.latin;
                }
                let mut restore = false;
                if self.caps_lock && !next_caps {
                    restore = self.latin_before_caps;
                    self.latin_before_caps = false;
                }
                self.caps_lock = next_caps;
                self.set_latin(if next_caps { true } else { restore });
            }
            return false;
        }
        if self.plain || !self.dict.valid() {
            return false;
        }
        if self.latin {
            return false;
        }
        if (k.mods & modifier::LOCK) != 0 {
            if self.composing() {
                self.commit.push_str(&self.raw_input);
                self.clear();
            }
            self.context_before.clear();
            return false;
        }

        let has_ctrl = (k.mods & modifier::CTRL) != 0;
        let has_alt_or_super = (k.mods & (modifier::ALT | modifier::SUPER)) != 0;
        let has_shift = (k.mods & modifier::SHIFT) != 0;

        if has_alt_or_super {
            return false;
        }

        // Ctrl+Delete: delete/tombstone highlighted learned candidate while composing
        if has_ctrl && k.sym == keysym::DELETE && self.composing() {
            self.ensure_candidates(self.highlighted + 1);
            if self.highlighted >= 0 && (self.highlighted as usize) < self.cands.len() {
                let c = self.cands[self.highlighted as usize].clone();
                if c.learned && !c.canonical_code.is_empty() {
                    self.store.remove_learned(&c.canonical_code, &c.text);
                    self.invalidate();
                }
            }
            return true;
        }
        // Ctrl+BackSpace: clear entire composition
        if has_ctrl && k.sym == keysym::BACK_SPACE && self.composing() {
            self.clear();
            return true;
        }
        if has_ctrl {
            return false;
        }

        // 9-key (T9 / 九宫格) digit keys 2..=9 and syllable separator key 1 (#739)
        if self.keys == Keys::NineKey && !has_shift {
            let d = digit_of(k.sym);
            if (2..=9).contains(&d) {
                if self.composing() && !self.is_nine_key_session() {
                    let h = self.highlighted;
                    self.select_at(h);
                    if self.composing() {
                        self.flush();
                    }
                }
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                self.trim_locked_syls_after(self.cursor_pos);
                self.raw_input
                    .insert(self.cursor_pos, (b'0' + d as u8) as char);
                self.cursor_pos += 1;
                self.highlighted = 0;
                self.invalidate();
                return true;
            } else if d == 1 && self.composing() && self.is_nine_key_session() {
                self.insert_nine_key_separator();
                return true;
            } else if d == 0 && self.composing() && self.is_nine_key_session() {
                return true;
            }
        }

        // Lowercase pinyin letters (a-z)
        if !has_shift && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            if self.composing() && self.is_nine_key_session() {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
            }
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            self.raw_input.insert(self.cursor_pos, k.sym as u8 as char);
            self.cursor_pos += 1;
            self.highlighted = 0;
            self.invalidate();
            return true;
        }

        // Syllable separator apostrophe while composing
        if k.sym == b'\'' as u32 && self.composing() {
            if self.is_nine_key_session() {
                self.insert_nine_key_separator();
            } else if self.cursor_pos > self.active_start()
                && self.raw_input.as_bytes()[self.cursor_pos - 1] != b'\''
            {
                self.raw_input.insert(self.cursor_pos, '\'');
                self.cursor_pos += 1;
                self.highlighted = 0;
                self.invalidate();
            }
            return true;
        }

        // Editing & navigation keys while composing
        if self.composing() {
            if k.sym == keysym::SPACE {
                let h = self.highlighted;
                self.select_at(h);
                return true;
            }
            let d = digit_of(k.sym);
            if !self.is_nine_key_session() && (0..=9).contains(&d) {
                let slot = if d == 0 { 9 } else { d - 1 };
                if slot < self.page_size {
                    let page_start = self.highlighted / self.page_size * self.page_size;
                    let idx = page_start + slot;
                    self.ensure_candidates(idx + 1);
                    if (idx as usize) < self.cands.len() {
                        self.select_at(idx);
                    }
                    return true;
                }
                return true;
            }
            if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
                let mut out = String::new();
                for sp in &self.locked {
                    out.push_str(&sp.simplified_text);
                }
                if self.traditional && !out.is_empty() {
                    out = self.dict.to_traditional(&out);
                }
                let active = self.active_input_view().to_owned();
                if self.is_nine_key_session() {
                    if !active.is_empty() {
                        self.ensure_candidates(1);
                        let shown = if !self.cands.is_empty()
                            && !self.cands[0].preedit.is_empty()
                            && self.cands[0].raw_end == active.len()
                        {
                            self.cands[0].preedit.clone()
                        } else {
                            active.clone()
                        };
                        let ab = active.as_bytes();
                        let mut clean = String::with_capacity(shown.len());
                        let mut ai = 0usize;
                        while ai < ab.len() && ab[ai] == b'\'' {
                            ai += 1;
                        }
                        for c in shown.chars() {
                            if c == ' ' || c == '\'' {
                                continue;
                            }
                            clean.push(c);
                            if ai < ab.len() {
                                ai += 1;
                            }
                            if ai < ab.len() && ab[ai] == b'\'' {
                                clean.push('\'');
                                while ai < ab.len() && ab[ai] == b'\'' {
                                    ai += 1;
                                }
                            }
                        }
                        out.push_str(&clean);
                    }
                } else {
                    out.push_str(&active);
                }
                self.commit.push_str(&out);
                self.append_context(&out);
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                self.clear();
                return true;
            }
            if k.sym == keysym::ESCAPE {
                self.clear();
                return true;
            }
            if k.sym == keysym::BACK_SPACE {
                if !self.locked_syls.is_empty() {
                    let last = self.locked_syls.last().unwrap();
                    if self.cursor_pos > last.next_pos {
                        self.raw_input.remove(self.cursor_pos - 1);
                        self.cursor_pos -= 1;
                    } else if self.cursor_pos > last.raw_end
                        && self.raw_input.as_bytes()[self.cursor_pos - 1] == b'\''
                    {
                        self.raw_input.remove(self.cursor_pos - 1);
                        self.cursor_pos -= 1;
                        self.locked_syls.last_mut().unwrap().next_pos = self.cursor_pos;
                    } else {
                        self.locked_syls.pop();
                    }
                    self.highlighted = 0;
                    self.invalidate();
                } else if !self.locked.is_empty() {
                    self.locked.pop();
                    self.cursor_pos = self.raw_input.len();
                    self.highlighted = 0;
                    self.invalidate();
                } else if self.cursor_pos > 0 {
                    self.raw_input.remove(self.cursor_pos - 1);
                    self.cursor_pos -= 1;
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::DELETE {
                if self.cursor_pos < self.raw_input.len() {
                    self.trim_locked_syls_after(self.cursor_pos);
                    self.raw_input.remove(self.cursor_pos);
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::UP {
                if self.highlighted > 0 {
                    self.highlighted -= 1;
                }
                return true;
            }
            if k.sym == keysym::DOWN {
                self.ensure_candidates(self.highlighted + 2);
                if ((self.highlighted + 1) as usize) < self.cands.len() {
                    self.highlighted += 1;
                }
                return true;
            }
            if k.sym == keysym::PAGE_UP || k.sym == b'-' as u32 {
                self.change_page(false);
                return true;
            }
            if k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32 {
                self.change_page(true);
                return true;
            }
            if k.sym == keysym::LEFT {
                self.move_cursor_step(false, has_shift);
                return true;
            }
            if k.sym == keysym::RIGHT {
                self.move_cursor_step(true, has_shift);
                return true;
            }
            if k.sym == b'[' as u32 || k.sym == b']' as u32 {
                self.select_character(k.sym == b'[' as u32);
                return true;
            }
            if is_committing_punct(k.sym) {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
                return self.handle_punctuation(k.sym as u8);
            }
            if (b'A' as u32..=b'Z' as u32).contains(&k.sym) {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                return false;
            }
            return false;
        }

        // Not composing
        if digit_of(k.sym) >= 0 {
            self.last_committed_digit = true;
            self.last_digit_sep = 0;
            self.context_before.clear();
            return false;
        }
        if (0x21..=0x7e).contains(&k.sym) {
            if self.handle_punctuation(k.sym as u8) {
                return true;
            }
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            self.context_before.clear();
            return false;
        }
        if k.sym == keysym::BACK_SPACE {
            RecentContext::pop_last_utf8_char(&mut self.context_before);
        } else if matches!(
            k.sym,
            keysym::RETURN
                | keysym::KP_ENTER
                | keysym::SPACE
                | keysym::LEFT
                | keysym::RIGHT
                | keysym::UP
                | keysym::DOWN
        ) {
            self.context_before.clear();
        }
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
        false
    }

    fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.preedit_with_candidate(0)
    }

    fn preedit_for(&mut self, index: i32) -> Preedit {
        self.preedit_with_candidate(index)
    }

    fn unfinished(&mut self) -> String {
        self.preedit().text().replace(' ', "")
    }

    fn input(&mut self) -> String {
        self.raw_input.clone()
    }

    fn active_input(&mut self) -> String {
        self.active_input_view().to_owned()
    }

    fn composing(&mut self) -> bool {
        !self.raw_input.is_empty()
    }

    fn flush(&mut self) {
        if !self.composing() {
            return;
        }
        let mut out = String::new();
        for sp in &self.locked {
            out.push_str(&sp.simplified_text);
        }
        let active = self.active_input_view().to_owned();
        if !active.is_empty() {
            self.ensure_candidates(1);
            if !self.cands.is_empty() {
                out.push_str(&self.cands[0].text);
            } else {
                out.push_str(&active);
            }
        }
        self.append_context(&out);
        if self.traditional {
            out = self.dict.to_traditional(&out);
        }
        self.commit.push_str(&out);
        self.clear();
    }

    fn flush_input(&mut self) {
        self.commit.push_str(&self.raw_input);
        self.context_before.clear();
        self.clear();
    }

    fn clear(&mut self) {
        self.raw_input.clear();
        self.locked.clear();
        self.locked_syls.clear();
        self.cursor_pos = 0;
        self.highlighted = 0;
        self.invalidate();
    }

    fn page_size(&mut self) -> i32 {
        self.page_size
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if !self.composing() || index < 0 {
            return None;
        }
        self.ensure_candidates(index + 1);
        self.cands
            .get(index as usize)
            .map(|c| self.to_public_candidate(c, index == 0))
    }

    fn highlighted(&mut self) -> i32 {
        if self.composing() {
            self.highlighted
        } else {
            -1
        }
    }

    fn select_at(&mut self, index: i32) {
        if !self.composing() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        if (index as usize) >= self.cands.len() {
            return;
        }
        let cand = self.cands[index as usize].clone();
        let active_st = self.active_start();
        let new_end = active_st + cand.raw_end;

        if new_end < self.raw_input.len() {
            self.locked.push(LockedSpan {
                _raw_start: active_st,
                raw_end: new_end,
                simplified_text: cand.text,
                canonical_code: cand.canonical_code,
            });
            self.locked_syls.retain(|ls| ls.raw_start >= new_end);
            let raw_b = self.raw_input.as_bytes();
            let mut expected_start = new_end;
            while expected_start < raw_b.len() && raw_b[expected_start] == b'\'' {
                expected_start += 1;
            }
            if self
                .locked_syls
                .first()
                .is_some_and(|first| first.raw_start != expected_start)
            {
                self.locked_syls.clear();
            }
            if self.cursor_pos < new_end {
                self.cursor_pos = new_end;
            }
            self.highlighted = 0;
            self.invalidate();
            return;
        }

        // Full composition commit
        let mut full_simp = String::new();
        let mut full_code = String::new();
        for sp in &self.locked {
            full_simp.push_str(&sp.simplified_text);
            if !sp.canonical_code.is_empty() {
                if !full_code.is_empty() {
                    full_code.push(' ');
                }
                full_code.push_str(&sp.canonical_code);
            }
        }
        full_simp.push_str(&cand.text);
        if !cand.canonical_code.is_empty() {
            if !full_code.is_empty() {
                full_code.push(' ');
            }
            full_code.push_str(&cand.canonical_code);
        }

        if self.learning {
            let mut learned_spans: HashSet<(String, String)> = HashSet::new();
            let mut learn_han = |store: &mut UserStore, code: &str, text: &str, min_chars: usize| {
                if code.is_empty() || text.is_empty() {
                    return;
                }
                let mut count = 0usize;
                for ch in text.chars() {
                    if !is_han(ch) {
                        return;
                    }
                    count += 1;
                }
                if count < min_chars {
                    return;
                }
                if !learned_spans.insert((code.to_owned(), text.to_owned())) {
                    return;
                }
                store.learn(code, text, true);
            };
            learn_han(&mut self.store, &full_code, &full_simp, 1);
            if !self.locked.is_empty() {
                for sp in &self.locked {
                    if sp.simplified_text != full_simp {
                        learn_han(&mut self.store, &sp.canonical_code, &sp.simplified_text, 2);
                    }
                }
                if cand.text != full_simp && (!cand.sentence || index > 0) {
                    learn_han(&mut self.store, &cand.canonical_code, &cand.text, 2);
                }
            }
        }

        let committed = if self.traditional {
            self.dict.to_traditional(&full_simp)
        } else {
            full_simp.clone()
        };
        self.commit.push_str(&committed);
        self.append_context(&full_simp);
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
        self.clear();
    }

    fn highlight_at(&mut self, index: i32) {
        if !self.composing() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        if (index as usize) < self.cands.len() {
            self.highlighted = index;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if !self.composing() || max <= 0 {
            return Vec::new();
        }
        self.ensure_candidates(max);
        let n = (max as usize).min(self.cands.len());
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(self.to_public_candidate(&self.cands[i], i == 0));
        }
        out
    }

    fn latin(&mut self) -> bool {
        self.latin
    }

    fn set_latin(&mut self, on: bool) {
        if on && self.composing() {
            self.commit.push_str(&self.raw_input);
            self.clear();
        }
        if on {
            self.context_before.clear();
        }
        self.latin = on;
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        sym != keysym::SHIFT_R
    }

    fn alternate(&mut self) -> bool {
        self.traditional
    }

    fn set_alternate(&mut self, on: bool) {
        self.traditional = on;
    }

    fn corrects(&mut self) -> bool {
        self.dict.valid() && !self.is_nine_key_session()
    }

    fn corrections(&mut self, letters: &str, max: i32) -> Vec<Candidate> {
        if !self.dict.valid() || letters.is_empty() || max <= 0 {
            return Vec::new();
        }
        self.lattice
            .decode_corrections(letters, max)
            .into_iter()
            .map(|c| Candidate {
                text: c.text,
                comment: c.comment,
                learned: false,
                sentence: c.sentence,
                partial: false,
            })
            .collect()
    }

    fn learn(&mut self, code: &str, text: &str) {
        if !self.dict.valid() || code.is_empty() || text.is_empty() {
            return;
        }
        if !text.chars().all(is_han) {
            return;
        }
        self.store.learn(code, text, self.learning);
        self.invalidate();
    }

    fn to_traditional(&self, s: &str) -> String {
        self.dict.to_traditional(s)
    }

    fn to_simplified(&self, s: &str) -> String {
        self.dict.to_simplified(s)
    }

    fn char_readings(&self, cp: char) -> Vec<String> {
        self.dict.char_readings(cp)
    }

    fn fuzzy_pinyin(&self) -> u16 {
        self.lattice.fuzzy_mask()
    }

    fn set_field(&mut self, field: Field) {
        self.plain = matches!(field, Field::Password | Field::Plain);
        if self.plain {
            self.context_before.clear();
            self.clear();
        }
    }

    fn reset_digit_separator(&mut self) {
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
    }

    fn set_context(&mut self, before: &str, _after: &str, _selection: bool) {
        let next = if self.plain || !self.dict.valid() {
            String::new()
        } else {
            self.dict
                .to_simplified(&RecentContext::utf8_tail(before, 64))
        };
        if next != self.context_before {
            self.context_before = next;
            self.invalidate();
        }
    }

    fn set_keys(&mut self, keys: Keys, _landscape: bool) {
        let was_nine = self.keys == Keys::NineKey;
        let now_nine = keys == Keys::NineKey;
        self.keys = keys;
        if was_nine != now_nine && self.composing() {
            self.clear();
        }
    }

    fn syllable_prefixes(&mut self) -> Vec<String> {
        if !self.composing() || !self.is_nine_key_session() {
            return Vec::new();
        }
        self.ensure_candidates(1);
        self.sidebar.iter().map(|e| e.text.clone()).collect()
    }

    fn select_syllable_prefix(&mut self, index: i32) -> bool {
        if !self.composing() || !self.is_nine_key_session() || index < 0 {
            return false;
        }
        self.ensure_candidates(1);
        let Some(e) = self.sidebar.get(index as usize).cloned() else {
            return false;
        };
        let next = LockedSyllable {
            raw_start: e.raw_start,
            raw_end: e.raw_end,
            next_pos: e.next_pos,
            syl_id: e.syl_id,
            init_id: e.init_id,
            text: e.text,
            is_prefix: e.is_prefix,
        };
        if let Some(last) = self.locked_syls.last_mut() {
            if last.is_prefix && next.raw_start == last.raw_start {
                *last = next;
            } else {
                self.locked_syls.push(next);
            }
        } else {
            self.locked_syls.push(next);
        }
        if self.cursor_pos < e.next_pos {
            self.cursor_pos = e.next_pos;
        }
        self.highlighted = 0;
        self.invalidate();
        true
    }

    fn move_cursor(&mut self, chars: i32) {
        if !self.composing() {
            return;
        }
        let min_pos = self.active_start();
        if chars < 0 {
            self.cursor_pos = min_pos;
        } else {
            self.cursor_pos = min_pos
                .saturating_add(chars as usize)
                .clamp(min_pos, self.raw_input.len());
        }
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        let mut dirty = false;
        if let Some(t) = s.traditional {
            self.traditional = t;
        }
        if let Some(fwp) = s.full_width_punctuation {
            self.full_width_punct = fwp;
        }
        if let Some(em) = s.emoji {
            if em != self.emoji {
                self.emoji = em;
                dirty = true;
            }
        }
        self.learning = learning;
        self.page_size = s.page_size.clamp(1, 128);
        if self.lattice.fuzzy_mask() != s.fuzzy_pinyin {
            self.lattice.set_fuzzy_mask(s.fuzzy_pinyin);
            dirty = true;
        }
        if dirty {
            self.invalidate();
        }
    }

    fn forget(&mut self) {
        self.store.forget();
        self.context_before.clear();
        self.invalidate();
    }

    fn forget_error(&self) -> String {
        self.store.forget_error().to_owned()
    }

    fn reload(&mut self) {
        self.clear();
        self.context_before.clear();
        self.store.reload();
    }

    fn deploy(&mut self) {
        self.reload();
    }

    fn save(&mut self) {
        self.store.save();
    }

    fn trim(&mut self) {
        if !self.composing() {
            self.cands.clear();
            self.cands.shrink_to_fit();
            self.sidebar.clear();
            self.sidebar.shrink_to_fit();
            self.cands_built_for = 0;
        }
    }

    fn available(&mut self) -> bool {
        self.dict.valid()
    }
}

pub fn make_pinyin(paths: &PinyinPaths) -> Box<dyn Engine> {
    Box::new(PinyinEngine::new(paths))
}
