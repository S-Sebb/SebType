//! Dynamic date/time shortcut candidates (`rq`, `sj`, `xq`, `dt`, `ts`, `rqzh`, `rqen`).

use std::time::{SystemTime, UNIX_EPOCH};

const ZH_DIGITS: [&str; 10] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];

fn zh_num(n: i32) -> String {
    if n < 10 {
        return ZH_DIGITS[n.clamp(0, 9) as usize].to_owned();
    }
    if n < 20 {
        let mut out = "十".to_owned();
        if n % 10 != 0 {
            out.push_str(ZH_DIGITS[(n % 10) as usize]);
        }
        return out;
    }
    let mut out = format!("{}十", ZH_DIGITS[(n / 10).clamp(0, 9) as usize]);
    if n % 10 != 0 {
        out.push_str(ZH_DIGITS[(n % 10) as usize]);
    }
    out
}

fn zh_year(year: i32) -> String {
    year.to_string()
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| ZH_DIGITS[(b - b'0') as usize])
        .collect()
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

    // Howard Hinnant civil-from-days algorithm.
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
        // SAFETY: `&t` points to a valid `TimeT` and `lt.as_mut_ptr()` points to writable,
        // properly aligned `Tm` storage (with trailing padding for glibc/musl `tm_gmtoff`/`tm_zone`).
        let ptr = unsafe { localtime_r(&t, lt.as_mut_ptr()) };
        if !ptr.is_null() {
            // SAFETY: `localtime_r` returned non-null, guaranteeing `lt` was initialized.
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
        // SAFETY: `st.as_mut_ptr()` points to a valid, aligned `SYSTEMTIME` struct; `GetLocalTime`
        // unconditionally initializes all fields before returning.
        unsafe { GetLocalTime(st.as_mut_ptr()) };
        // SAFETY: `GetLocalTime` populated every field of `st`.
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

/// Returns formatted date/time candidates for shortcut codes (`rq`, `sj`, `xq`, `dt`, `ts`, `rqzh`, `rqen`).
pub(super) fn date_time_candidates(code: &str) -> Vec<String> {
    if !matches!(code, "rq" | "sj" | "xq" | "dt" | "ts" | "rqzh" | "rqen") {
        return Vec::new();
    }
    let cal = std::env::var("SEBTYPE_PINYIN_FIXED_TIME")
        .ok()
        .filter(|v| !v.is_empty() && !v.starts_with('+'))
        .and_then(|v| v.parse::<i64>().ok())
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
