use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use regex::Regex;
use serde_json::{json, Value};

use crate::adb::{wait_for, Adb, Error, Result};
use crate::checks::{
    finish_with_cleanup, parse_prefixes, resolve_wanted, CheckRunner, CheckSpec, CleanupErrors,
};
use crate::image::encode_solid_rgb_png;
use crate::keyboard::{
    KeyboardDriver, ALL_ACTIONS, APPLY, CLIPBOARD_ACTION, CLIPBOARD_SEARCH, CLOSE_BAR,
    CLOSE_SEARCH, EMOJI_ACTION, FACES, FAILURE_NOTICES, IMAGE_CLIP, IME, KEEP_CLIPBOARD,
    KEYBOARD_WAIT_SECS, MODES_ACTION, MOVE_KEYBOARD, OLD_SETTINGS, OPEN_BAR, PASTE_ACTION, PKG,
    PREPARING, QUICK_CLIP, QUICK_IMAGE, RESET, RESIZE, RESIZE_CORNER, SEARCH, SETTINGS,
    SETTINGS_ACTION, SHORTER, SPACE_LABELS, TALLER, UNDO_ACTION,
};
use crate::ui::{
    edit_text, find_settings_row, is_row_checked, parse_uiautomator_xml, Bounds, UiNode,
};

type OptionDump = (String, Vec<(Vec<String>, Option<bool>)>);

const RIME_USER: &str = "/data/user/0/dev.sebb.sebtype/files/rime/user";
const RIME_SHARED: &str = "/data/user/0/dev.sebb.sebtype/no_backup/rime/shared";
const EXTERNAL: &str = "/storage/emulated/0/Android/data/dev.sebb.sebtype/files";
const WORDS: &str = "content://user_dictionary/words";
const SHORTCUT: &str = "qvz";
const SHORTCUT_PHRASE: &str = "plimbo vexter";
const EN_WORD: &str = "zorbleq";
const JA_CODE: &str = "hashi";
const FUZZY_CODE: &str = "zengzi";
const FUZZY_WORD: &str = "政治";

const SET_UP_RE: &str =
    r"Set up (?:rime_ice|pinyin) in (\d+) ms(?: \(deployed: (yes|no)\))?, self-test (\w+)";

const PADS: &[(&str, &str, &str)] = &[
    ("number", "numpad", "123456-789 ,0."),
    ("pin", "pin", "1234567890"),
    ("phone", "phone", "123456-789 *0#"),
    ("date", "date", "123456-789/0."),
    ("time", "time", "123456:789 0."),
    ("datetime", "datetime", "123456-789/:0 "),
];

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn layouts_dir() -> PathBuf {
    let cwd_rel = PathBuf::from("android/app/src/main/assets/layouts");
    if cwd_rel.is_dir() {
        return cwd_rel;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../android/app/src/main/assets/layouts")
}

/// Returns the complete ordered dependency graph of all checks in `chinese`.
pub fn check_specs() -> Vec<CheckSpec> {
    let spec = |name: &str, needs: &[&str], after: &[&str]| CheckSpec {
        name: name.to_string(),
        needs: needs.iter().map(|s| (*s).to_string()).collect(),
        after: after.iter().map(|s| (*s).to_string()).collect(),
    };
    vec![
        spec("first-install", &[], &[]),
        spec("fresh-nothing-external", &["first-install"], &[]),
        spec("ranh", &["first-install"], &[]),
        spec("lh-in-bar", &["first-install"], &[]),
        spec("dan-cut-cell", &["first-install"], &[]),
        spec("dan-before-dang", &["first-install"], &[]),
        spec("fast-typing-zh", &["ranh"], &[]),
        spec("rq-date", &["first-install"], &[]),
        spec("hm-pinned", &["first-install"], &[]),
        spec("typo-corrected", &["first-install"], &[]),
        spec("learn-picked-word", &["lh-in-bar"], &[]),
        spec("zh-model-typo", &["first-install"], &[]),
        spec("zh-model-sentence", &["first-install"], &[]),
        spec("zh-model-split-word", &["first-install"], &[]),
        spec("zh-model-correction", &["first-install"], &[]),
        spec("zh-model-context-after-idle-stop", &["zh-model-typo"], &[]),
        spec("learned-after-restart", &["learn-picked-word"], &[]),
        spec("password-after-restart", &["ranh"], &[]),
        spec("password-plain", &["first-install"], &[]),
        spec("pin-plain", &["first-install"], &[]),
        spec("pad-number", &["first-install"], &[]),
        spec("pad-pin", &["first-install"], &[]),
        spec("pad-phone", &["first-install"], &[]),
        spec("pad-date", &["first-install"], &[]),
        spec("pad-time", &["first-install"], &[]),
        spec("pad-datetime", &["first-install"], &[]),
        spec("pad-globe", &["first-install"], &[]),
        spec("visible-password-plain", &["first-install"], &[]),
        spec("private-no-learning", &["first-install"], &[]),
        spec("url-no-learning", &["first-install"], &[]),
        spec("normal-still-learns", &["first-install"], &[]),
        spec("failure-visible", &["first-install"], &[]),
        spec("failure-recovers", &["failure-visible"], &[]),
        spec(
            "recovery-keeps-learned",
            &["failure-recovers", "learn-picked-word"],
            &[],
        ),
        spec("update-redeploys", &["first-install"], &[]),
        spec("update-keeps-chinese", &["update-redeploys"], &[]),
        spec(
            "update-keeps-learned",
            &["update-redeploys", "learn-picked-word"],
            &[],
        ),
        spec("zh-hant-on", &["first-install"], &[]),
        spec("zh-hant-after-restart", &["zh-hant-on"], &[]),
        spec(
            "zh-hant-off",
            &["first-install"],
            &["zh-hant-on", "learn-picked-word"],
        ),
        spec("ja-chip", &["first-install"], &[]),
        spec("ja-katakana-candidate", &["ja-chip"], &[]),
        spec("ja-katakana-mode", &["ja-chip"], &[]),
        spec("ja-new-field-resets", &["ja-chip"], &[]),
        spec("ja-undo-conversion", &["ja-chip"], &[]),
        spec("ja-undo-after-cursor-move", &["ja-chip"], &[]),
        spec("ja-undo-after-paste", &["ja-chip"], &[]),
        spec("ja-undo-while-composing", &["ja-chip"], &[]),
        spec("fast-typing-ja", &["ja-chip"], &[]),
        spec("ja-menu-has-no-zh-switch", &["ja-chip"], &[]),
        spec("ja-cold-starts", &["ja-chip"], &[]),
        spec("ja-personal-word-after-restart", &["ja-chip"], &[]),
        spec("ja-unloads-when-idle", &["ja-chip"], &[]),
        spec("en-model-waits-for-letter", &["ja-chip"], &[]),
        spec("fast-typing-en", &["en-model-waits-for-letter"], &[]),
        spec("zh-waits-for-zh", &["ja-chip"], &[]),
        spec("hw-typing-zh", &["first-install"], &[]),
        spec("hw-typing-ja", &["first-install"], &[]),
        spec("en-failure-visible", &["first-install"], &[]),
        spec("zh-globe-types-letters", &["ranh"], &[]),
        spec("ja-globe-types-letters", &["ja-chip"], &[]),
        spec("en-period-space-stays", &["first-install"], &[]),
        spec("en-sentence-capital", &["first-install"], &[]),
        spec("en-picked-suggestion-period", &["first-install"], &[]),
        spec("emoji-picks", &["first-install"], &[]),
        spec("caps-lock", &["en-model-waits-for-letter"], &[]),
        spec("en-shift-cancels-capital", &["first-install"], &[]),
        spec("en-double-space-period", &["first-install"], &[]),
        spec("en-personal-word", &["first-install"], &[]),
        spec("en-backspace-reverts", &["first-install"], &[]),
        spec("en-reopen-word", &["first-install"], &[]),
        spec("en-emoji-suggestion", &["first-install"], &[]),
        spec("settings-action", &["first-install"], &[]),
        spec("custom-enter-action", &["first-install"], &[]),
        spec("ja-enter-commits-conversion", &["ja-chip"], &[]),
        spec("clipboard-paste", &["first-install"], &[]),
        spec("quick-clip", &["first-install"], &[]),
        spec("quick-clip-secret", &["first-install"], &[]),
        spec("emoji-search", &["first-install"], &[]),
        spec("emoji-ascii", &["first-install"], &[]),
        spec("clipboard-search", &["first-install"], &[]),
        spec("zh-search-waits", &["ja-chip"], &[]),
        spec("clipboard-image-paste", &["first-install"], &[]),
        spec("clipboard-today-image", &["first-install"], &[]),
        spec("modes-one-handed", &["first-install"], &[]),
        spec("modes-split", &["first-install"], &[]),
        spec("modes-floating", &["first-install"], &[]),
        spec("modes-height", &["first-install"], &[]),
        spec("swipe-space-cursor", &["first-install"], &[]),
        spec("swipe-delete-words", &["first-install"], &[]),
        spec("swipe-delete-cjk", &["first-install"], &[]),
        spec("slide-to-letter", &["first-install"], &[]),
        spec("modes-floating-resized", &["first-install"], &[]),
        spec("modes-floating-resize", &["first-install"], &[]),
        spec("modes-floating-resize-edge", &["first-install"], &[]),
        spec("modes-floating-short-window", &["first-install"], &[]),
        spec("modes-floating-narrowest", &["first-install"], &[]),
        spec("modes-globe-list", &["first-install"], &[]),
        spec("update-from-futo-app", &[], &[]),
    ]
}

struct ChineseSuite {
    drv: KeyboardDriver,
    apk: PathBuf,
    bumped_apk: PathBuf,
    main_apk: Option<PathBuf>,
    learned: Option<String>,
}

fn first_n(v: &[String], n: usize) -> &[String] {
    &v[..v.len().min(n)]
}

fn is_han(ch: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&ch)
}

fn require_spot(spots: &HashMap<String, (i32, i32)>, label: &str) -> Result<(i32, i32)> {
    spots
        .get(label)
        .copied()
        .ok_or_else(|| Error::fail(format!("key {label:?} not found on keyboard")))
}

fn require_char_key(keys: &HashMap<char, (i32, i32, i32)>, ch: char) -> Result<(i32, i32)> {
    keys.get(&ch)
        .map(|&(x, y, _)| (x, y))
        .ok_or_else(|| Error::fail(format!("key {ch:?} not found on keyboard")))
}

impl ChineseSuite {
    fn external_files(&self) -> Result<Vec<String>> {
        let out = self
            .drv
            .adb
            .shell(&[&format!("ls -A {EXTERNAL} 2>/dev/null || true")])?;
        Ok(out.split_whitespace().map(str::to_string).collect())
    }

    fn wait_set_up(&self, timeout: u64) -> Result<(u64, Option<u64>, bool, usize)> {
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        let re_install =
            Regex::new(r"Installed the bundled (?:rime-ice|Chinese data) in (\d+) ms").unwrap();
        let cap_vals = wait_for(
            "Chinese to be set up",
            || {
                let text = self.drv.logcat()?;
                if let Some(c) = re_setup.captures(&text) {
                    let ms: u64 = c[1].parse().unwrap_or(0);
                    let deployed = c.get(2).map(|m| m.as_str() == "yes").unwrap_or(false);
                    let selftest = c[3].to_string();
                    Ok(Some((ms, deployed, selftest)))
                } else {
                    Ok(None)
                }
            },
            timeout,
            Duration::from_secs(2),
        )?;
        let text = self.drv.logcat()?;
        let install_ms = re_install
            .captures(&text)
            .and_then(|c| c[1].parse::<u64>().ok());
        let runs = re_setup.find_iter(&text).count();
        self.drv.adb.logcat_clear()?;
        if cap_vals.2 != "passed" {
            return Err(Error::fail(format!("self-test {} after setup", cap_vals.2)));
        }
        Ok((cap_vals.0, install_ms, cap_vals.1, runs))
    }

    fn fresh_install(&mut self) -> Result<String> {
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        self.drv.adb.uninstall(PKG)?;
        self.drv.adb.install(&self.apk, false)?;
        wait_for(
            "SebType to be listed as a keyboard",
            || {
                let imes = self.drv.adb.shell(&["ime", "list", "-a", "-s"])?;
                Ok(imes.contains(IME).then_some(()))
            },
            30,
            Duration::from_secs(1),
        )?;
        self.drv.adb.shell(&["ime", "enable", IME])?;
        self.drv.adb.logcat_clear()?;

        self.drv.open_field(None, None, false)?;
        let ns0 = self.drv.nodes()?;
        let q = *KeyboardDriver::keys(&ns0)
            .get(&'q')
            .ok_or_else(|| Error::fail("key 'q' not found on keyboard"))?;
        self.drv.adb.shell(&["input", "text", "hi"])?;
        wait_for(
            "the keyboard back in the field",
            || {
                let ns = self.drv.nodes()?;
                let k = KeyboardDriver::keys(&ns);
                Ok((!k.is_empty()).then_some(k))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(1));
        self.drv.tap_globe()?;
        thread::sleep(Duration::from_millis(300));
        let ready_first = re_setup.is_match(&self.drv.logcat()?);
        self.drv.adb.input_tap(q.0, q.1)?;

        let ns = wait_for(
            "the keyboard on screen during setup",
            || {
                self.drv.keyboard_frame = None;
                let ns = self.drv.nodes()?;
                Ok(self.drv.keyboard_frame.map(|_| ns))
            },
            10,
            Duration::from_secs(1),
        )?;
        let notice: Vec<String> = ns
            .iter()
            .filter(|n| PREPARING.iter().any(|p| n.label().starts_with(p)))
            .map(|n| n.label().to_string())
            .collect();
        if !notice.is_empty() {
            self.drv
                .adb
                .shell(&["screencap -p /sdcard/sebtype-indicator.png"])?;
            self.drv.adb.pull(
                "/sdcard/sebtype-indicator.png",
                &self.drv.logdir.join("chinese-indicator.png"),
            )?;
        }
        let field: Vec<String> = ns
            .iter()
            .filter(|n| n.class == "android.widget.EditText")
            .map(|n| n.label().to_string())
            .collect();
        let (setup, install, deployed, runs) = self.wait_set_up(240)?;
        let meanwhile = if ready_first {
            "Chinese was ready before 中 came up".to_string()
        } else if field != ["hiq"] {
            return Err(Error::fail(format!(
                "typed hi in English and q during setup; the field shows {field:?}"
            )));
        } else {
            let seen = if let Some(first_notice) = notice.first() {
                format!("中 showed {first_notice:?} meanwhile")
            } else {
                "setup ended before the bar was read".to_string()
            };
            format!("{seen}, keys typed plain letters")
        };
        if runs != 1 {
            return Err(Error::fail(format!("{runs} setups logged; expected one")));
        }
        let mut tables = "zh.dict mmapped from APK";
        if deployed && self.drv.root_available {
            let built_out = self.drv.adb.root(&format!("ls {RIME_USER}/build"))?;
            let rebuilt: Vec<&str> = built_out
                .split_whitespace()
                .filter(|f| f.ends_with(".bin"))
                .collect();
            if !rebuilt.is_empty() {
                return Err(Error::fail(format!(
                    "rebuilt on the phone: {} (setup {setup} ms)",
                    rebuilt.join(", ")
                )));
            }
            tables = "prebuilt tables used";
        }
        let install_str = match install {
            Some(ms) => ms.to_string(),
            None => "None".to_string(),
        };
        Ok(format!(
            "first run from the setup screen: install {install_str} ms, set up in {setup} ms all told; {meanwhile}; {tables}"
        ))
    }

    fn nothing_external(&self) -> Result<String> {
        let left = self.external_files()?;
        if !left.is_empty() {
            return Err(Error::fail(format!("external files: {left:?}")));
        }
        Ok("nothing under the app's external files".to_string())
    }

    fn expect_first(&mut self, text: &str, word: &str) -> Result<String> {
        let got = self.drv.candidates_for(text, false, None)?;
        if got.first().map(String::as_str) != Some(word) || got.iter().any(|c| c.starts_with('［'))
        {
            return Err(Error::fail(format!("{text} -> {:?}", first_n(&got, 6))));
        }
        Ok(format!("{text} -> {:?}", first_n(&got, 6)))
    }

    fn lh_in_top(&mut self) -> Result<String> {
        let got = self.drv.candidates_for("lh", true, None)?;
        let top10 = first_n(&got, 10);
        let Some(pos) = top10.iter().position(|c| c == "厉害") else {
            return Err(Error::fail(format!(
                "lh -> {:?} (厉害 not in the first ten)",
                first_n(&got, 12)
            )));
        };
        Ok(format!("lh -> {top10:?}, 厉害 at {}", pos + 1))
    }

    fn bar_widths(&mut self) -> Result<HashMap<String, i32>> {
        let ns = self.drv.nodes()?;
        let (bar_top, bar_bottom) = self
            .drv
            .bar_row(&ns)
            .ok_or_else(|| Error::fail("no suggestion bar for bar_widths"))?;
        let parsed = parse_uiautomator_xml(&self.drv.last_xml)?;
        let mut widths = HashMap::new();
        for n in parsed {
            let label = n.label();
            if !label.is_empty() && n.class == "android.widget.TextView" {
                if let Some(b) = n.bounds {
                    let cy = b.center_y();
                    if bar_top < cy && cy < bar_bottom {
                        widths.insert(label.to_string(), b.width());
                    }
                }
            }
        }
        Ok(widths)
    }

    fn dan_cut_cell(&mut self) -> Result<String> {
        let got = self.drv.candidates_for("dan", false, None)?;
        let widths = self.bar_widths()?;
        let whole = widths
            .iter()
            .filter(|(c, _)| c.chars().count() == 1 && c.as_str() != "淡")
            .map(|(_, &w)| w)
            .min()
            .ok_or_else(|| Error::fail("no single-char candidate cell in bar"))?;
        let dan_w = widths.get("淡").copied().unwrap_or(0);
        let in_bar = dan_w >= whole - 2;
        let grid = self.drv.expanded_candidates()?;
        if !in_bar && !grid.iter().any(|c| c == "淡") {
            return Err(Error::fail(format!(
                "dan -> bar {got:?} (淡 {dan_w} px wide, a whole cell {whole}), expanded {:?}",
                first_n(&grid, 6)
            )));
        }
        let place = if in_bar { "bar" } else { "expanded view" };
        Ok(format!(
            "dan -> bar {got:?} (淡 {dan_w} px wide, a whole cell {whole}), expanded {:?}: 淡 whole in the {place}",
            first_n(&grid, 6)
        ))
    }

    fn dan_before_dang(&mut self) -> Result<String> {
        let got_full = self.drv.candidates_for("dan", true, None)?;
        let got = first_n(&got_full, 20);
        let dan: Vec<&str> = ["但", "单", "弹", "蛋", "淡"]
            .into_iter()
            .filter(|c| got.iter().any(|g| g == c))
            .collect();
        let dang_idx = got.iter().position(|g| g == "当");
        let late: Vec<&str> = match dang_idx {
            Some(di) => dan
                .iter()
                .copied()
                .filter(|c| {
                    got.iter()
                        .position(|g| g == c)
                        .map(|p| p > di)
                        .unwrap_or(false)
                })
                .collect(),
            None => Vec::new(),
        };
        if dan.len() < 5 || !late.is_empty() {
            let reason = if !late.is_empty() {
                format!("{late:?}")
            } else {
                "dan characters missing".to_string()
            };
            return Err(Error::fail(format!("dan -> {got:?}: {reason} after 当")));
        }
        Ok(format!("dan -> {got:?}"))
    }

    fn fast_typing_zh(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_fast("ranh ranh ranh ranh ", 10)?;
        let text = self.drv.field_text()?;
        if text != "然后然后然后然后" {
            return Err(Error::fail(format!(
                "typed 'ranh ' four times, 10 ms apart; the field shows {text:?}"
            )));
        }
        Ok(format!("'ranh ' × 4, 10 ms apart -> {text:?}"))
    }

    fn rq_date(&mut self) -> Result<String> {
        let got = self.drv.candidates_for("rq", false, None)?;
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        if !got.iter().any(|c| c == &today) {
            return Err(Error::fail(format!(
                "rq -> {:?}, no {today}",
                first_n(&got, 6)
            )));
        }
        Ok(format!("rq -> {:?}", first_n(&got, 6)))
    }

    fn learn_lower_candidate(&mut self, explicit_word: Option<&str>) -> Result<String> {
        let got = self.drv.candidates_for("lh", true, None)?;
        let word = match explicit_word {
            Some(w) => w.to_string(),
            None => {
                let picked = got
                    .iter()
                    .skip(1)
                    .find(|w| w.chars().next().map(is_han).unwrap_or(false))
                    .ok_or_else(|| {
                        Error::fail(format!("no Chinese candidate after first in {got:?}"))
                    })?
                    .clone();
                self.learned = Some(picked.clone());
                picked
            }
        };
        let idx = got
            .iter()
            .position(|c| c == &word)
            .ok_or_else(|| Error::fail(format!("{word} not in lh candidates {got:?}")))?;
        if idx == 0 {
            return Err(Error::fail(format!(
                "lh -> {got:?}: {word} is already first, nothing to learn"
            )));
        }
        self.drv.tap_candidate(&word)?;
        let after = self.drv.candidates_for("lh", false, None)?;
        if after.first().map(String::as_str) != Some(word.as_str()) {
            return Err(Error::fail(format!(
                "picked {word} from place {}; next lh -> {:?}",
                idx + 1,
                first_n(&after, 6)
            )));
        }
        Ok(format!(
            "picked {word} from place {}; next lh -> {:?}",
            idx + 1,
            first_n(&after, 6)
        ))
    }

    fn expect_model_first(&mut self, text: &str, word: &str) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys(text)?;
        let mut got: Vec<String> = Vec::new();
        let waited = wait_for(
            &format!("{word} first"),
            || {
                let ns = self.drv.nodes()?;
                got = self.drv.candidates(&ns);
                Ok((got.first().map(String::as_str) == Some(word)).then_some(()))
            },
            30,
            Duration::from_secs(1),
        );
        if waited.is_err() {
            return Err(Error::fail(format!("{text} -> {:?}", first_n(&got, 6))));
        }
        self.drv.tap_candidate(word)?;
        let field = self.drv.field_text()?;
        if field != word {
            return Err(Error::fail(format!("picking {word} wrote {field:?}")));
        }
        Ok(format!("{text} -> {:?}", first_n(&got, 6)))
    }

    fn split_word_after_context(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys("wozaiqu")?;
        self.drv.tap_candidate("我再去")?;
        let text = self.drv.field_text()?;
        if text != "我再去" {
            return Err(Error::fail(format!(
                "picked 我再去; the field shows {text:?}"
            )));
        }
        self.drv.type_keys("jiangeshen")?;
        let mut got: Vec<String> = Vec::new();
        let waited = wait_for(
            "健个身 first",
            || {
                let ns = self.drv.nodes()?;
                got = self.drv.candidates(&ns);
                Ok((got.first().map(String::as_str) == Some("健个身")).then_some(()))
            },
            30,
            Duration::from_secs(1),
        );
        if waited.is_err() {
            return Err(Error::fail(format!(
                "我再去 + jiangeshen -> {:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!("我再去 + jiangeshen -> {:?}", first_n(&got, 6)))
    }

    fn correction_on_first_page(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        let got = self.drv.candidates_for("youkuaiyoouhao", true, None)?;
        if !first_n(&got, 5).iter().any(|c| c == "又快又好") {
            return Err(Error::fail(format!(
                "youkuaiyoouhao -> {:?}",
                first_n(&got, 8)
            )));
        }
        self.drv.tap_candidate("又快又好")?;
        let field = self.drv.field_text()?;
        if field != "又快又好" {
            return Err(Error::fail(format!("picking 又快又好 wrote {field:?}")));
        }
        Ok(format!("youkuaiyoouhao -> {:?}", first_n(&got, 5)))
    }

    fn model_context_after_idle_stop(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys("zhonghuarenmingonghe")?;
        self.drv.tap_candidate("中华人民共和")?;
        let text = self.drv.field_text()?;
        if text != "中华人民共和" {
            return Err(Error::fail(format!(
                "picked 中华人民共和; the field shows {text:?}"
            )));
        }
        self.drv.adb.logcat_clear()?;
        self.drv.nodes()?;
        self.drv.tap_globe()?;
        wait_for(
            "Chinese to unload",
            || {
                let log = self.drv.logcat()?;
                Ok(
                    (log.contains("Chinese unloaded") || log.contains("Rime unloaded"))
                        .then_some(()),
                )
            },
            240,
            Duration::from_secs(5),
        )?;
        self.drv.nodes()?;
        self.drv.tap_globe()?;
        let mut got: Vec<String> = Vec::new();
        let waited = wait_for(
            "国 among the next words",
            || {
                let ns = self.drv.nodes()?;
                got = self.drv.candidates(&ns);
                Ok(first_n(&got, 5).iter().any(|c| c == "国").then_some(()))
            },
            120,
            Duration::from_secs(2),
        );
        if waited.is_err() {
            return Err(Error::fail(format!(
                "after the idle stop, the next words for 中华人民共和 are {:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "Rime unloaded and set up again; next words {:?}",
            first_n(&got, 6)
        ))
    }

    fn learned_survives_restart(&mut self) -> Result<String> {
        self.drv.restart_app()?;
        let (setup, _, deployed, _) = self.wait_set_up(240)?;
        if deployed {
            return Err(Error::fail(format!(
                "a restart deployed again ({setup} ms)"
            )));
        }
        let word = self
            .learned
            .clone()
            .ok_or_else(|| Error::fail("no learned word recorded"))?;
        self.expect_first("lh", &word)
    }

    fn password_plain(&mut self, kind: &str) -> Result<String> {
        self.drv.open_field(Some(kind), None, false)?;
        self.drv.type_keys("lh")?;
        let ns = self.drv.nodes()?;
        let got = self.drv.candidates(&ns);
        let field: Vec<String> = ns
            .iter()
            .filter(|n| n.class == "android.widget.EditText")
            .map(|n| n.label().to_string())
            .collect();
        if !got.is_empty() || (kind == "visible-password" && field != ["lh"]) {
            return Err(Error::fail(format!(
                "typed lh into a {kind} field: bar {:?}, field {field:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "typed lh into a {kind} field: no candidates, field {field:?}"
        ))
    }

    fn password_after_restart(&mut self) -> Result<String> {
        for _ in 0..3 {
            self.drv.restart_app()?;
            self.wait_set_up(240)?;
            for _ in 0..3 {
                self.drv.nodes()?;
            }
            self.password_plain("visible-password")?;
        }
        Ok("typed lh into a visible-password field after each of 3 restarts".to_string())
    }

    fn pin_plain(&mut self) -> Result<String> {
        self.drv.open_field(Some("pin"), None, false)?;
        let frame = self
            .drv
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame for pin_plain"))?;
        for row in 0..3 {
            let y = frame.top as f64 + (row as f64 + 0.5) * (frame.bottom - frame.top) as f64 / 4.0;
            let x = frame.left as f64 + (frame.right - frame.left) as f64 / 8.0;
            self.drv.adb.input_tap(x as i32, y as i32)?;
        }
        thread::sleep(Duration::from_millis(1500));
        let ns = self.drv.nodes()?;
        let got = self.drv.candidates(&ns);
        let field: Vec<String> = ns
            .iter()
            .filter(|n| n.class == "android.widget.EditText")
            .map(|n| n.label().to_string())
            .collect();
        if !got.is_empty() || field.len() != 1 || field[0].chars().count() != 3 {
            return Err(Error::fail(format!(
                "tapped 3 keypad keys in a PIN field: bar {:?}, field {field:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "tapped 3 keypad keys in a PIN field: no candidates, field {field:?}"
        ))
    }

    fn pad_keys(&self, pad: &str) -> Result<Vec<(Value, i32, i32)>> {
        let path = layouts_dir().join(format!("{pad}.json"));
        let raw = fs::read_to_string(&path)
            .map_err(|e| Error::fail(format!("failed to read {}: {e}", path.display())))?;
        let val: Value = serde_json::from_str(&raw)?;
        let rows = val
            .get("rows")
            .and_then(|v| v.as_array())
            .ok_or_else(|| Error::fail(format!("no rows array in {}", path.display())))?;
        let frame = self
            .drv
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame for pad_keys"))?;
        let row_count = rows.len() as f64;
        let mut out = Vec::new();
        for (r, row_val) in rows.iter().enumerate() {
            let Some(keys) = row_val.as_array() else {
                continue;
            };
            let mut at = 0.0f64;
            for key in keys {
                let w = key
                    .get("width")
                    .or_else(|| key.get("gap"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1.0);
                let x =
                    frame.left as f64 + (at + w / 2.0) * (frame.right - frame.left) as f64 / 10.0;
                let y = frame.top as f64
                    + (r as f64 + 0.5) * (frame.bottom - frame.top) as f64 / row_count;
                out.push((key.clone(), x as i32, y as i32));
                at += w;
            }
        }
        Ok(out)
    }

    fn pad_types(&mut self, kind: &str) -> Result<String> {
        let &(_, pad, want) = PADS
            .iter()
            .find(|(k, _, _)| *k == kind)
            .ok_or_else(|| Error::fail(format!("unknown pad kind {kind}")))?;
        self.drv.open_field(Some(kind), None, false)?;
        for (key, x, y) in self.pad_keys(pad)? {
            let is_text = key.get("text").is_some();
            let is_space = key.get("code").and_then(|v| v.as_str()) == Some("space");
            if is_text || is_space {
                self.drv.adb.input_tap(x, y)?;
            }
        }
        let field = match wait_for(
            &format!("{want:?} in the {kind} field"),
            || {
                let t = self.drv.field_text()?;
                Ok((t == want).then_some(t))
            },
            15,
            Duration::from_secs(1),
        ) {
            Ok(f) => f,
            Err(_) => self.drv.field_text()?,
        };
        if field != want {
            let _ = self.drv.screenshot(&format!("pad-{kind}.png"));
            return Err(Error::fail(format!(
                "tapped the {pad} pad's keys: field {field:?}, want {want:?}"
            )));
        }
        Ok(format!("{pad} pad typed {field:?}"))
    }

    fn pad_globe(&mut self) -> Result<String> {
        self.drv.open_field(Some("number"), None, false)?;
        let keys = self.pad_keys("numpad")?;
        let (_, x, y) = keys
            .into_iter()
            .find(|(k, _, _)| k.get("code").and_then(|v| v.as_str()) == Some("keyboards"))
            .ok_or_else(|| Error::fail("no keyboards key in numpad layout"))?;
        self.drv.adb.input_tap(x, y)?;
        let res = wait_for(
            "the keyboard chooser",
            || {
                let ns = self.drv.nodes()?;
                Ok(ns.iter().any(|n| n.label() == "SebType").then_some(()))
            },
            10,
            Duration::from_secs(1),
        );
        if res.is_err() {
            let _ = self.drv.screenshot("pad-globe.png");
        }
        let _ = self.drv.adb.input_keyevent("KEYCODE_BACK", false);
        res?;
        Ok("the number pad's globe opened the keyboard chooser".to_string())
    }

    fn no_learning_in(&mut self, kind: &str, code: &str) -> Result<String> {
        let before = self.drv.candidates_for(code, false, None)?;
        let word = before
            .get(2)
            .ok_or_else(|| Error::fail(format!("{code} had fewer than 3 candidates: {before:?}")))?
            .clone();
        let got = self.drv.candidates_for(code, false, Some(kind))?;
        if !got.iter().any(|c| c == &word) {
            return Err(Error::fail(format!(
                "{code} -> {:?}, but in a {kind} field -> {:?}",
                first_n(&before, 6),
                first_n(&got, 6)
            )));
        }
        self.drv.tap_candidate(&word)?;
        let after = self.drv.candidates_for(code, false, None)?;
        if first_n(&after, 2).iter().any(|c| c == &word) {
            return Err(Error::fail(format!(
                "picked {word} for {code} in a {kind} field; next {code} -> {:?}",
                first_n(&after, 6)
            )));
        }
        Ok(format!(
            "picked {word} (3rd) for {code} in a {kind} field; next {code} -> {:?}",
            first_n(&after, 6)
        ))
    }

    fn normal_still_learns(&mut self, code: &str) -> Result<String> {
        let cands = self.drv.candidates_for(code, false, None)?;
        let word = cands
            .get(2)
            .ok_or_else(|| Error::fail(format!("{code} had fewer than 3 candidates: {cands:?}")))?
            .clone();
        self.drv.tap_candidate(&word)?;
        let after = self.drv.candidates_for(code, false, None)?;
        if after.first().map(String::as_str) != Some(word.as_str()) {
            return Err(Error::fail(format!(
                "picked {word} for {code}; next {code} -> {:?}",
                first_n(&after, 6)
            )));
        }
        Ok(format!(
            "picked {word} (3rd) for {code}; next {code} -> {:?}",
            first_n(&after, 6)
        ))
    }

    fn update_over_itself(&mut self) -> Result<String> {
        self.drv.adb.logcat_clear()?;
        self.drv.adb.install(&self.bumped_apk, true)?;
        let re_prep =
            Regex::new(r"(?:Prepared pinyin ahead in|Set up (?:rime_ice|pinyin) in) (\d+) ms")
                .unwrap();
        let ms = wait_for(
            "Chinese update prep",
            || {
                let log = self.drv.logcat()?;
                Ok(re_prep.captures(&log).map(|c| c[1].to_string()))
            },
            240,
            Duration::from_secs(2),
        )?;
        wait_for(
            "SebType to be listed again",
            || {
                let imes = self.drv.adb.shell(&["ime", "list", "-s"])?;
                Ok(imes.contains(IME).then_some(()))
            },
            30,
            Duration::from_secs(1),
        )?;
        if self.drv.open_field(None, None, false).is_err() {
            self.drv.open_field(None, None, false)?;
        }
        Ok(format!("the update alone prepared Chinese in {ms} ms"))
    }

    fn failure_is_visible(&mut self) -> Result<String> {
        if !self.drv.old_mode
            && self
                .drv
                .adb
                .root(&format!("ls {RIME_SHARED} 2>&1; true"))?
                .contains("No such file")
        {
            return Ok("skipped: PinyinEngine maps zh.dict read-only from the APK".to_string());
        }
        self.drv.adb.shell(&["am", "force-stop", PKG])?;
        self.drv.adb.root(&format!(
            "rm -rf {RIME_SHARED}/rime_ice.dict.yaml {RIME_SHARED}/build/rime_ice.table.bin {RIME_USER}/build"
        ))?;
        self.drv.adb.logcat_clear()?;
        self.drv.open_field(None, None, false)?;
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        wait_for(
            "the setup to finish",
            || Ok(re_setup.is_match(&self.drv.logcat()?).then_some(())),
            240,
            Duration::from_secs(2),
        )?;
        let notice = wait_for(
            "the failure notice",
            || {
                let ns = self.drv.nodes()?;
                Ok(ns
                    .into_iter()
                    .find(|n| FAILURE_NOTICES.contains(&n.label()))
                    .map(|n| n.label().to_string()))
            },
            15,
            Duration::from_secs(1),
        )?;
        Ok(format!("bar shows {notice:?}"))
    }

    fn failure_recovers(&mut self) -> Result<String> {
        if !self.drv.old_mode
            && self
                .drv
                .adb
                .root(&format!("ls {RIME_SHARED} 2>&1; true"))?
                .contains("No such file")
        {
            return Ok("skipped: PinyinEngine maps zh.dict read-only from the APK".to_string());
        }
        self.drv.adb.logcat_clear()?;
        let ns = self.drv.nodes()?;
        let notice = ns
            .into_iter()
            .find(|n| FAILURE_NOTICES.contains(&n.label()))
            .ok_or_else(|| Error::fail("failure notice not found on screen"))?;
        self.drv.tap_candidate(notice.label())?;
        let (setup, install, _, _) = self.wait_set_up(240)?;
        let got = self.drv.candidates_for("ranh", false, None)?;
        if got.first().map(String::as_str) != Some("然后") {
            return Err(Error::fail(format!(
                "after the retry ranh -> {:?}",
                first_n(&got, 6)
            )));
        }
        let install_str = match install {
            Some(ms) => ms.to_string(),
            None => "None".to_string(),
        };
        Ok(format!(
            "tap reinstalled ({install_str} ms) and set up ({setup} ms); ranh -> {:?}",
            first_n(&got, 3)
        ))
    }

    fn menu_switch(&mut self) -> Result<Option<(bool, i32, i32)>> {
        let ns = self.drv.nodes()?;
        let labels: HashSet<&str> = ns.iter().map(UiNode::label).collect();
        if !(labels.contains("简体") && labels.contains("繁體")) {
            return Ok(None);
        }
        let sw = ns
            .iter()
            .find(|n| n.label() == "繁體")
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("繁體 node has no bounds"))?;
        let re_chk = Regex::new(r#"checkable="true" checked="(true|false)""#).unwrap();
        let checked = re_chk
            .captures(&self.drv.last_xml)
            .map(|c| &c[1] == "true")
            .unwrap_or(false);
        Ok(Some((checked, sw.0, sw.1)))
    }

    fn set_traditional(&mut self, on: bool, shot: Option<&str>) -> Result<()> {
        self.drv.open_menu()?;
        let sw = wait_for(
            "the 简/繁 switch",
            || self.menu_switch(),
            10,
            Duration::from_secs(1),
        )?;
        if sw.0 != on {
            self.drv.adb.input_tap(sw.1, sw.2)?;
            wait_for(
                &format!("the switch to turn {}", if on { "on" } else { "off" }),
                || Ok(self.menu_switch()?.filter(|(checked, _, _)| *checked == on)),
                10,
                Duration::from_secs(1),
            )?;
        }
        if let Some(name) = shot {
            self.drv.screenshot(name)?;
        }
        self.drv.close_menu()?;
        Ok(())
    }

    fn traditional_on(&mut self) -> Result<String> {
        self.set_traditional(true, Some("36-menu-switch.png"))?;
        let got = self.drv.candidates_for("houlai", false, None)?;
        self.drv.screenshot("36-traditional-candidates.png")?;
        if got.first().map(String::as_str) != Some("後來") {
            return Err(Error::fail(format!(
                "繁 on: houlai -> {:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!("繁 on: houlai -> {:?}", first_n(&got, 6)))
    }

    fn traditional_after_restart(&mut self) -> Result<String> {
        self.drv.restart_app()?;
        self.wait_set_up(240)?;
        self.drv.open_menu()?;
        let sw = wait_for(
            "the 简/繁 switch",
            || self.menu_switch(),
            10,
            Duration::from_secs(1),
        )?;
        self.drv.close_menu()?;
        let got = self.drv.candidates_for("houlai", false, None)?;
        if !sw.0 || got.first().map(String::as_str) != Some("後來") {
            return Err(Error::fail(format!(
                "after a restart the switch is {}, houlai -> {:?}",
                if sw.0 { "on" } else { "off" },
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "after a restart the switch stays on, houlai -> {:?}",
            first_n(&got, 6)
        ))
    }

    fn traditional_off(&mut self, passed: &HashSet<String>) -> Result<String> {
        self.set_traditional(false, None)?;
        let got = self.drv.candidates_for("houlai", false, None)?;
        if got.first().map(String::as_str) != Some("后来") {
            return Err(Error::fail(format!(
                "繁 off: houlai -> {:?}",
                first_n(&got, 6)
            )));
        }
        if !passed.contains("learn-picked-word") {
            return Ok(format!("繁 off: houlai -> {:?}", first_n(&got, 6)));
        }
        let word = self
            .learned
            .clone()
            .ok_or_else(|| Error::fail("no learned word recorded"))?;
        let learned_res = self.expect_first("lh", &word)?;
        Ok(format!(
            "繁 off: houlai -> {:?}; learned {word} still first: {learned_res}",
            first_n(&got, 6)
        ))
    }

    fn katakana_candidate(&mut self) -> Result<String> {
        let got = self.drv.candidates_for("nihongo", false, None)?;
        self.drv.screenshot("japanese-hiragana.png")?;
        if !got.iter().any(|c| c == "ニホンゴ") || got.first().map(String::as_str) != Some("日本語")
        {
            return Err(Error::fail(format!(
                "nihongo in あ -> {:?}",
                first_n(&got, 6)
            )));
        }
        let ns = self.drv.nodes()?;
        if self.drv.chip(&ns).map(|(l, _, _)| l).as_deref() != Some("あ") {
            return Err(Error::fail("the chip isn't on あ beside the candidates"));
        }
        Ok(format!(
            "nihongo in あ -> {:?}; the chip stays beside them",
            first_n(&got, 6)
        ))
    }

    fn katakana_mode(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.tap_chip("ア")?;
        self.drv.type_keys("nihongo")?;
        let text = self.drv.field_text()?;
        self.drv.screenshot("japanese-katakana.png")?;
        if text != "ニホンゴ" {
            return Err(Error::fail(format!(
                "typed nihongo in ア; the field shows {text:?}"
            )));
        }
        self.drv.tap_chip("あ")?;
        self.drv.type_keys("a")?;
        let text2 = self.drv.field_text()?;
        if !text2.ends_with('あ') {
            return Err(Error::fail(format!(
                "back in あ, typed a; the field shows {text2:?}"
            )));
        }
        Ok(format!(
            "ア: nihongo -> ニホンゴ; back in あ: a -> {text2:?}"
        ))
    }

    fn new_field_resets(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.tap_chip("ア")?;
        self.drv.open_field(None, None, false)?;
        let c = wait_for(
            "the chip",
            || {
                let ns = self.drv.nodes()?;
                Ok(self.drv.chip(&ns))
            },
            10,
            Duration::from_secs(1),
        )?;
        if c.0 != "あ" {
            return Err(Error::fail(format!(
                "a new field opened with the chip on {}",
                c.0
            )));
        }
        Ok("ア in one field, あ in the next".to_string())
    }

    fn undo(&mut self, expect: &str) -> Result<()> {
        self.drv.adb.logcat_clear()?;
        self.drv.action(UNDO_ACTION)?;
        self.drv.settle(30)?;
        let log = self.drv.logcat()?;
        let re = Regex::new(r"Undo: (Mozc's|the app's)").unwrap();
        let went: Vec<&str> = re
            .captures_iter(&log)
            .map(|c| c.get(1).unwrap().as_str())
            .collect();
        if went != [expect] {
            return Err(Error::fail(format!(
                "Undo went to {went:?}, not [{expect:?}]"
            )));
        }
        Ok(())
    }

    fn undo_conversion(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys("nihongo")?;
        self.drv.tap_candidate("日本語")?;
        self.drv.settle(30)?;
        let text = self.drv.field_text()?;
        if text != "日本語" {
            return Err(Error::fail(format!(
                "nihongo, 日本語 picked: the field shows {text:?}"
            )));
        }
        self.undo("Mozc's")?;
        let text = self.drv.field_text()?;
        let ns = self.drv.nodes()?;
        let got = self.drv.candidates(&ns);
        self.drv.screenshot("japanese-undo.png")?;
        if text != "にほんご" || !got.iter().any(|c| c == "日本語") {
            return Err(Error::fail(format!(
                "Undo after 日本語: the field shows {text:?}, the bar {:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "日本語 committed, Undo -> {text:?}, the bar {:?}",
            first_n(&got, 3)
        ))
    }

    fn converted(&mut self, word: &str, reading: &str) -> Result<String> {
        let before = self.drv.field_text()?;
        self.drv.type_keys(reading)?;
        self.drv.tap_candidate(word)?;
        self.drv.settle(30)?;
        let text = self.drv.field_text()?;
        let expected = format!("{before}{word}");
        if text != expected {
            return Err(Error::fail(format!(
                "{reading}, {word} picked after {before:?}: the field shows {text:?}"
            )));
        }
        Ok(text)
    }

    fn undo_keeps(&mut self, was: &str, wrong: &str, what: &str) -> Result<String> {
        self.undo("the app's")?;
        let text = self.drv.field_text()?;
        if text == wrong {
            return Err(Error::fail(format!(
                "{what}, then Undo: {was:?} became {text:?}"
            )));
        }
        Ok(text)
    }

    fn undo_after_cursor_move(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.converted("日本語", "nihongo")?;
        let was = self.converted("寿司", "sushi")?;
        for _ in 0..2 {
            self.drv.adb.input_keyevent("KEYCODE_DPAD_LEFT", true)?;
        }
        thread::sleep(Duration::from_millis(1500));
        let after = self.undo_keeps(&was, "日すし寿司", "the cursor moved")?;
        Ok(format!("{was:?}, the cursor moved, Undo -> {after:?}"))
    }

    fn undo_after_paste(&mut self) -> Result<String> {
        self.drv.open_field(None, Some("xyz"), false)?;
        self.converted("日本語", "nihongo")?;
        self.drv.action(ALL_ACTIONS)?;
        self.drv.tap_label(PASTE_ACTION, 10)?;
        self.drv.settle(30)?;
        let was = self.drv.field_text()?;
        if was != "日本語xyz" {
            return Err(Error::fail(format!(
                "日本語, then Paste: the field shows {was:?}"
            )));
        }
        let after = self.undo_keeps(&was, "日本語にほんご", "pasted")?;
        Ok(format!("{was:?}, Undo -> {after:?}"))
    }

    fn undo_while_composing(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        let ns = self.drv.nodes()?;
        if !ns.iter().any(|n| CLOSE_BAR.contains(&n.label())) {
            self.drv.tap_label(OPEN_BAR, 10)?;
        }
        self.drv.type_keys("nihongo")?;
        self.undo("the app's")?;
        let text = self.drv.field_text()?;
        let ns2 = self.drv.nodes()?;
        let got = self.drv.candidates(&ns2);
        if (text != "にほんご" && !text.is_empty()) || got.iter().any(|c| c == "日本語") {
            return Err(Error::fail(format!(
                "nihongo typed, Undo: the field shows {text:?}, the bar {:?}",
                first_n(&got, 6)
            )));
        }
        Ok(format!(
            "nihongo typed, Undo -> {text:?}, the bar {:?}",
            first_n(&got, 3)
        ))
    }

    fn fast_typing_ja(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_fast("watashihanihongowohanasu", 10)?;
        let text = self.drv.field_text()?;
        if text != "わたしはにほんごをはなす" {
            return Err(Error::fail(format!(
                "typed watashihanihongowohanasu 10 ms apart in 日; the field shows {text:?}"
            )));
        }
        Ok(format!("watashihanihongowohanasu, 10 ms apart -> {text:?}"))
    }

    fn no_switch_in_japanese(&mut self) -> Result<String> {
        self.drv.open_menu()?;
        let sw = self.menu_switch()?;
        self.drv.close_menu()?;
        if sw.is_some() {
            return Err(Error::fail("the menu shows the 简/繁 switch in 日"));
        }
        Ok("日's menu has no 简/繁 switch".to_string())
    }

    fn sebtype_crashes(&self) -> Result<usize> {
        let log = self.drv.adb.adb(&["logcat", "-b", "crash", "-d"])?;
        let short_pkg = &PKG[PKG.len().saturating_sub(15)..];
        let pat = format!(
            r"Fatal signal .*\({}\)|Process: {},",
            regex::escape(short_pkg),
            regex::escape(PKG)
        );
        let re = Regex::new(&pat).unwrap();
        Ok(re.find_iter(&log).count())
    }

    fn cold_starts_in_japanese(&mut self, n: usize) -> Result<String> {
        self.drv.adb.adb(&["logcat", "-b", "crash", "-c"])?;
        for i in 0..n {
            self.drv.stop_keyboard()?;
            if let Err(e) = self
                .drv
                .open_field(None, None, false)
                .and_then(|()| self.drv.type_keys("ka"))
            {
                let crashes = self.sebtype_crashes().unwrap_or(0);
                return Err(Error::fail(format!(
                    "start {}: {e}; {crashes} crashes so far",
                    i + 1
                )));
            }
            let text = self.drv.field_text()?;
            if text != "か" {
                return Err(Error::fail(format!(
                    "start {}: typed ka, the field shows {text:?}",
                    i + 1
                )));
            }
        }
        let crashes = self.sebtype_crashes()?;
        if crashes > 0 {
            return Err(Error::fail(format!("{crashes} crashes in {n} starts")));
        }
        Ok(format!("{n} starts in 日, no crash; ka -> か each time"))
    }

    fn personal_word_after_restart(&mut self) -> Result<String> {
        self.drv.adb.adb(&["logcat", "-b", "crash", "-c"])?;
        self.drv.stop_keyboard()?;
        self.drv.adb.root(&format!(
            "content insert --uri {WORDS} --bind word:s:SebType語 --bind 'shortcut:s:てすとご\t1' --bind locale:s:ja --bind frequency:i:250 --bind appid:i:0"
        ))?;
        let res = (|| -> Result<Vec<String>> {
            let query = self
                .drv
                .adb
                .root(&format!("content query --uri {WORDS} --projection word"))?;
            if !query.contains("SebType語") {
                return Err(Error::fail(
                    "SebType語 didn't reach Android's user dictionary",
                ));
            }
            self.drv.candidates_for("tesutogo", false, None)
        })();
        let del_res = self
            .drv
            .adb
            .root(&format!(
                "content delete --uri {WORDS} --where \"word='SebType語'\""
            ))
            .map(|_| ());
        let got = match finish_with_cleanup(res, del_res) {
            Ok(g) => g,
            Err(e) => {
                let crashes = self.sebtype_crashes().unwrap_or(0);
                return Err(Error::fail(format!("{e}; {crashes} crashes")));
            }
        };
        if !got.iter().any(|c| c == "SebType語") {
            return Err(Error::fail(format!(
                "tesutogo -> {:?}, without the personal word SebType語",
                first_n(&got, 6)
            )));
        }
        Ok(format!("tesutogo -> {:?}", first_n(&got, 6)))
    }

    fn mozc_log(&self) -> Result<String> {
        let tag = if self.drv.old_mode {
            "JapaneseIME"
        } else {
            "SebType"
        };
        self.drv
            .adb
            .shell(&[&format!("logcat -d -s {tag} || true")])
    }

    fn ja_unloads_when_idle(&mut self) -> Result<String> {
        self.drv.to_japanese()?;
        self.drv.type_keys("ka")?;
        self.drv.adb.logcat_clear()?;
        self.drv.tap_globe()?;
        thread::sleep(Duration::from_secs(2));
        let ns = self.drv.nodes()?;
        if self.drv.chip(&ns).is_some() {
            return Err(Error::fail("the globe didn't leave 日"));
        }
        wait_for(
            "Mozc to unload",
            || Ok(self.mozc_log()?.contains("Mozc unloaded").then_some(())),
            240,
            Duration::from_secs(5),
        )?;
        self.drv.to_japanese()?;
        self.drv.type_keys("ka")?;
        let text = self.drv.field_text()?;
        if text != "か" {
            return Err(Error::fail(format!(
                "after the unload, typed ka in 日; the field shows {text:?}"
            )));
        }
        let log = self.mozc_log()?;
        let re = Regex::new(r"Mozc loaded again in (\d+) ms").unwrap();
        let ms = re
            .captures(&log)
            .map(|c| c[1].to_string())
            .ok_or_else(|| Error::fail("日 worked, but no log of Mozc loading again"))?;
        Ok(format!(
            "unloaded in EN; back in 日 Mozc loaded again in {ms} ms, ka -> か"
        ))
    }

    fn en_loads(&self) -> Result<usize> {
        let trace = self.drv.adb.root("atrace --async_dump")?;
        let re = Regex::new(r"B\|\d+\|SebType load\b").unwrap();
        Ok(re.find_iter(&trace).count())
    }

    fn en_model_waits_for_letter(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        let ns = self.drv.nodes()?;
        if self.drv.chip(&ns).is_some() {
            self.drv.tap_globe()?;
        }
        self.drv.stop_keyboard()?;
        self.drv.adb.logcat_clear()?;
        self.drv
            .adb
            .root(&format!("atrace --async_start -b 4096 -a {PKG} view"))?;
        let res = (|| -> Result<usize> {
            self.drv.open_field(None, None, false)?;
            thread::sleep(Duration::from_secs(10));
            let loads0 = self.en_loads()?;
            if loads0 > 0 {
                return Err(Error::fail(format!(
                    "the model began loading {loads0} time(s) in an empty field before any letter"
                )));
            }
            self.drv.type_keys("th")?;
            let ns2 = self.drv.nodes()?;
            let got = self.drv.candidates(&ns2);
            if !got.iter().all(|c| c.is_ascii()) {
                return Err(Error::fail(format!(
                    "th -> {:?}: the keyboard is in 中, not EN",
                    first_n(&got, 6)
                )));
            }
            wait_for(
                "the model to load after a letter",
                || {
                    let n = self.en_loads()?;
                    Ok((n > 0).then_some(n))
                },
                60,
                Duration::from_secs(2),
            )
        })();
        let stop_res = self
            .drv
            .adb
            .root("atrace --async_stop > /dev/null")
            .map(|_| ());
        let loads = finish_with_cleanup(res, stop_res)?;
        let log = self.drv.logcat()?;
        if let Some(line) = log.lines().find(|l| l.contains("sebtype-lm:")) {
            return Err(Error::fail(format!(
                "the model failed to load after a letter: {line}"
            )));
        }
        Ok(format!(
            "empty field: no load began; after typing th: {loads} load(s), none failed"
        ))
    }

    fn fast_typing_en(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_fast("the cat sat. on the mat ", 10)?;
        let want = "The cat sat. On the mat ";
        let text = self.drv.field_text()?;
        if text != want {
            return Err(Error::fail(format!(
                "typed {:?} 10 ms apart in EN; the field shows {text:?}",
                want.to_lowercase()
            )));
        }
        self.drv.open_field(None, None, false)?;
        self.drv
            .type_fast("the quick brown fox jumps over the lazy dog ", 100)?;
        let slow = "The quick brown fox jumps over the lazy dog ";
        let text100 = self.drv.field_text()?;
        if text100 != slow {
            return Err(Error::fail(format!(
                "typed {:?} 100 ms apart in EN; the field shows {text100:?}",
                slow.to_lowercase()
            )));
        }
        Ok(format!(
            "{:?}, 10 ms apart -> {text:?}; 100 ms apart -> {text100:?}",
            want.to_lowercase()
        ))
    }

    fn fresh_in_english(&mut self) -> Result<()> {
        self.drv.open_field(None, None, false)?;
        self.drv.nodes()?;
        self.drv.pick_language("中文 (拼音)")?;
        self.drv.to_english()?;
        self.drv.stop_keyboard()?;
        self.drv.adb.logcat_clear()?;
        self.drv.open_field(None, None, false)?;
        thread::sleep(Duration::from_secs(10));
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        if re_setup.is_match(&self.drv.logcat()?) {
            return Err(Error::fail("a keyboard that started in EN started Rime"));
        }
        Ok(())
    }

    fn burst_into_chinese(&self, points: &[(i32, i32)]) -> Result<()> {
        let globe = self.drv.globe_spot()?;
        self.drv
            .adb
            .root("sync; echo 3 > /proc/sys/vm/drop_caches")?;
        let mut all = Vec::with_capacity(points.len() + 1);
        all.push(globe);
        all.extend_from_slice(points);
        self.drv.monkey_taps(&all, 10)
    }

    fn setup_took(&self) -> Result<String> {
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        let log = self.drv.logcat()?;
        Ok(match re_setup.captures(&log) {
            Some(c) => format!("Rime set up in {} ms", &c[1]),
            None => "no setup logged".to_string(),
        })
    }

    fn keys_waited(&self) -> Result<Option<usize>> {
        let log = self.drv.adb.shell(&["logcat -d -s SebType || true"])?;
        let re = Regex::new(r"Fed (\d+) keys that waited for Rime").unwrap();
        Ok(re.captures(&log).and_then(|c| c[1].parse().ok()))
    }

    fn zh_waits_for_zh(&mut self) -> Result<String> {
        self.fresh_in_english()?;
        let ns = wait_for(
            "the keyboard",
            || {
                let ns = self.drv.nodes()?;
                Ok((!KeyboardDriver::keys(&ns).is_empty()).then_some(ns))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        let k = KeyboardDriver::keys(&ns);
        let space = ns
            .iter()
            .find(|n| SPACE_LABELS.contains(&n.label()))
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("Space key not found"))?;
        let delete = ns
            .iter()
            .find(|n| n.label() == "Delete")
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("Delete key not found"))?;
        let mut pts = Vec::new();
        for ch in "ranh".chars() {
            let &(x, y, _) = k
                .get(&ch)
                .ok_or_else(|| Error::fail(format!("key {ch:?} not found")))?;
            pts.push((x, y));
        }
        pts.push(space);
        pts.push(delete);
        self.burst_into_chinese(&pts)?;
        let text = wait_for(
            "the field to show what was typed",
            || {
                let t = self.drv.field_text()?;
                Ok((!t.is_empty()).then_some(t))
            },
            30,
            Duration::from_secs(1),
        )
        .unwrap_or_default();
        let took = self.setup_took()?;
        let waited = self.keys_waited()?;
        let ns2 = self.drv.nodes()?;
        let bar = self.drv.candidates(&ns2);
        self.drv.to_english()?;
        if text != "然" {
            return Err(Error::fail(format!(
                "ranh, Space, Delete typed while Rime started ({took}): field {text:?}, bar {:?}",
                first_n(&bar, 6)
            )));
        }
        let Some(w) = waited else {
            return Err(Error::fail(format!(
                "no key waited for Rime ({took}): the burst didn't overlap its start"
            )));
        };
        Ok(format!(
            "ranh, Space, Delete typed while Rime started ({took}, {w} keys waited) -> field 然"
        ))
    }

    fn globe_types_letters(&mut self, to_zh: bool, name: &str) -> Result<String> {
        if to_zh {
            self.drv.to_chinese()?;
        } else {
            self.drv.to_japanese()?;
        }
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys("phizz")?;
        let ns = self.drv.nodes()?;
        let before = self.drv.candidates(&ns);
        let shown = edit_text(&ns);
        if before.is_empty() {
            return Err(Error::fail(format!("typed phizz in {name}; no candidates")));
        }
        self.drv.tap_globe()?;
        let text = match wait_for(
            "the field to show phizz",
            || {
                let t = self.drv.field_text()?;
                Ok((t == "phizz").then_some(t))
            },
            10,
            Duration::from_secs(1),
        ) {
            Ok(t) => t,
            Err(_) => self.drv.field_text()?,
        };
        if text != "phizz" {
            return Err(Error::fail(format!(
                "phizz in {name} (field {shown:?}), then the globe: field {text:?}"
            )));
        }
        Ok(format!(
            "phizz in {name} (field {shown:?}, {:?}); after the globe the field reads phizz",
            first_n(&before, 3)
        ))
    }

    fn typed_as(&mut self, text: &str, want: &str) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text(text)?;
        let got = self.drv.field_text()?;
        if got != want {
            return Err(Error::fail(format!(
                "typed {text:?}; the field shows {got:?}, not {want:?}"
            )));
        }
        Ok(format!("typed {text:?} -> {got:?}"))
    }

    fn emoji_picks(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(EMOJI_ACTION)?;
        self.drv.tap_label(&["grinning face"], 10)?;
        let t1 = self.drv.field_text()?;
        if t1 != "😀" {
            return Err(Error::fail(format!("grinning face typed {t1:?}")));
        }
        self.drv.open_field(None, None, false)?;
        self.drv.action(EMOJI_ACTION)?;
        let ns = self.drv.nodes()?;
        let recent = ns
            .iter()
            .find(|n| n.label() == "Recently used")
            .and_then(|n| n.center());
        let first = ns
            .iter()
            .find(|n| n.label() == "grinning face")
            .and_then(|n| n.center());
        match (recent, first) {
            (Some((_, ry)), Some((_, fy))) if fy <= ry + 200 => {}
            _ => {
                return Err(Error::fail("grinning face isn't first under Recently used"));
            }
        }
        let ns2 = self.drv.nodes()?;
        let tab = ns2
            .iter()
            .find(|n| n.label() == "People & Body" && n.class == "android.widget.Button")
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("People & Body tab not found"))?;
        self.drv.adb.input_tap(tab.0, tab.1)?;
        thread::sleep(Duration::from_secs(1));
        let hand = wait_for(
            "waving hand",
            || Ok(self.drv.node("waving hand")?.and_then(|n| n.center())),
            10,
            Duration::from_secs(1),
        )?;
        self.drv
            .adb
            .input_swipe(hand.0, hand.1, hand.0, hand.1, 800)?;
        thread::sleep(Duration::from_secs(1));
        self.drv.tap_label(&["👋🏽"], 10)?;
        let t2 = self.drv.field_text()?;
        if t2 != "👋🏽" {
            return Err(Error::fail(format!("the medium skin tone typed {t2:?}")));
        }
        Ok(
            "grinning face -> 😀, first among the recent ones; waving hand's medium tone -> 👋🏽"
                .to_string(),
        )
    }

    fn keep_clipboard(&mut self) -> Result<()> {
        self.drv.open_field(None, None, false)?;
        self.drv.action(CLIPBOARD_ACTION)?;
        if self.drv.node("Clipboard history is off")?.is_some() {
            self.drv.tap_label(KEEP_CLIPBOARD, 10)?;
        }
        Ok(())
    }

    fn clipboard_paste(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.keep_clipboard()?;
        let text = format!("sebclip-paste-{}", now_ns());
        self.drv.open_field(None, Some(&text), false)?;
        thread::sleep(Duration::from_secs(4));
        self.drv.open_field(None, None, false)?;
        self.drv.action(CLIPBOARD_ACTION)?;
        self.drv.tap_label(&[text.as_str()], 10)?;
        let got = self.drv.field_text()?;
        if got != text {
            return Err(Error::fail(format!("the clip pasted {got:?}")));
        }
        Ok(format!("kept and pasted {text}"))
    }

    fn quick_clip(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let text = format!("sebclip-quick-{}", now_ns());
        self.drv.open_field(None, Some(&text), false)?;
        wait_for(
            "the quick clip",
            || {
                let ns = self.drv.nodes()?;
                Ok(ns
                    .iter()
                    .any(|n| QUICK_CLIP.contains(&n.label()))
                    .then_some(()))
            },
            10,
            Duration::from_secs(1),
        )?;
        self.drv.tap_label(QUICK_CLIP, 10)?;
        let got = self.drv.field_text()?;
        if got != text {
            return Err(Error::fail(format!("the quick clip pasted {got:?}")));
        }
        let ns2 = self.drv.nodes()?;
        if ns2.iter().any(|n| QUICK_CLIP.contains(&n.label())) {
            return Err(Error::fail(
                "the quick clip is still offered after it was pasted",
            ));
        }
        Ok(format!("offered and pasted {text}"))
    }

    fn emoji_search(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(EMOJI_ACTION)?;
        self.drv.tap_label(SEARCH, 10)?;
        self.drv.type_text("grinning")?;
        self.drv.tap_label(&["grinning face"], 10)?;
        self.drv.tap_label(CLOSE_SEARCH, 10)?;
        let got = self.drv.field_text()?;
        if got != "😀" {
            return Err(Error::fail(format!(
                "grinning face from the search typed {got:?}"
            )));
        }
        Ok("searched grinning -> 😀".to_string())
    }

    fn emoji_ascii(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(EMOJI_ACTION)?;
        self.drv.tap_label(FACES, 10)?;
        self.drv.tap_label(&["smiley face"], 10)?;
        let got = self.drv.field_text()?;
        if got != ":) " {
            return Err(Error::fail(format!("smiley face typed {got:?}")));
        }
        Ok("smiley face -> ':) '".to_string())
    }

    fn clipboard_search(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.keep_clipboard()?;
        let n = now_ns();
        let found = format!("sebclip-found-{n}");
        let other = format!("sebclip-other-{n}");
        for text in [&found, &other] {
            self.drv.open_field(None, Some(text), false)?;
            thread::sleep(Duration::from_secs(4));
        }
        self.drv.open_field(None, None, false)?;
        self.drv.action(CLIPBOARD_ACTION)?;
        self.drv.tap_label(CLIPBOARD_SEARCH, 10)?;
        self.drv.type_text("found")?;
        wait_for(&found, || self.drv.node(&found), 10, Duration::from_secs(1))?;
        if self.drv.node(&other)?.is_some() {
            return Err(Error::fail(format!("searching found still shows {other}")));
        }
        self.drv.tap_label(&[found.as_str()], 10)?;
        let got = self.drv.field_text()?;
        if got != found {
            return Err(Error::fail(format!("the found clip pasted {got:?}")));
        }
        Ok(format!("found and pasted {found}, {other} left out"))
    }

    fn clipboard_image_paste(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.keep_clipboard()?;
        self.drv.open_field(None, None, true)?;
        thread::sleep(Duration::from_secs(4));
        self.drv.open_field(Some("image"), None, false)?;
        self.drv.tap_label(QUICK_IMAGE, 10)?;
        let got = wait_for(
            "the pasted image",
            || {
                let t = self.drv.field_text()?;
                Ok(t.starts_with("image ").then_some(t))
            },
            10,
            Duration::from_secs(1),
        )?;
        if !got.starts_with("image image/png ") {
            return Err(Error::fail(format!("the quick clip pasted {got:?}")));
        }
        self.drv.open_field(Some("image"), None, false)?;
        self.drv.action(CLIPBOARD_ACTION)?;
        self.drv.tap_label(IMAGE_CLIP, 10)?;
        let got2 = wait_for(
            "the pasted image",
            || {
                let t = self.drv.field_text()?;
                Ok(t.starts_with("image ").then_some(t))
            },
            10,
            Duration::from_secs(1),
        )?;
        if got2 != got {
            return Err(Error::fail(format!(
                "the history's image pasted {got2:?}, the quick clip {got:?}"
            )));
        }
        Ok(format!("quick clip and history both pasted: {got}"))
    }

    fn clipboard_today_image(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.keep_clipboard()?;
        let now = now_ms();
        let old = format!("sebclip-today-old-{now}");
        let new = format!("sebclip-today-new-{now}");
        let saved = json!([
            {
                "timestamp": now - 3000,
                "pinned": false,
                "text": old,
                "uri": null,
                "mimeTypes": ["text/plain"],
            },
            {
                "timestamp": now - 2000,
                "pinned": false,
                "text": null,
                "uri": null,
                "mimeTypes": ["image/png"],
                "backingFile": "sebtype281.png",
                "sizeMb": 0.01,
            },
            {
                "timestamp": now - 1000,
                "pinned": false,
                "text": new,
                "uri": null,
                "mimeTypes": ["text/plain"],
            },
        ]);
        let json_bytes = serde_json::to_vec(&saved)?;
        let png_bytes = encode_solid_rgb_png(64, 48, 0xc2, 0x50, 0x6a)?;
        for (name, data) in [
            ("clipboard.json", &json_bytes),
            ("sebtype281.png", &png_bytes),
        ] {
            let local = self.drv.logdir.join(name);
            fs::write(&local, data)?;
            self.drv
                .adb
                .push(&local, &format!("/data/local/tmp/{name}"))?;
        }
        let files = format!("/data/data/{PKG}/files");
        self.drv.adb.shell(&["am", "force-stop", PKG])?;
        self.drv.adb.root(&format!(
            "mkdir -p {files}/clipboardfiles && mv /data/local/tmp/clipboard.json {files}/ && \
             mv /data/local/tmp/sebtype281.png {files}/clipboardfiles/ && \
             chown -R $(stat -c %u:%g {files}) {files}/clipboard.json {files}/clipboardfiles && \
             restorecon -R {files}"
        ))?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(CLIPBOARD_ACTION)?;

        let listed = |ns: &[UiNode]| -> Vec<String> {
            let mut v: Vec<String> = ns
                .iter()
                .map(|n| n.label().to_string())
                .filter(|s| {
                    s.contains("sebclip") || IMAGE_CLIP.contains(&s.as_str()) || s == "null"
                })
                .collect();
            v.sort();
            v
        };

        let ns = wait_for(
            &new,
            || {
                let ns = self.drv.nodes()?;
                Ok(ns.iter().any(|n| n.label() == new).then_some(ns))
            },
            10,
            Duration::from_secs(1),
        )?;
        let shown: HashMap<String, (i32, i32)> = ns
            .iter()
            .filter_map(|n| n.center().map(|c| (n.label().to_string(), c)))
            .collect();
        let image = IMAGE_CLIP.iter().find_map(|i| shown.get(*i).copied());
        let Some(new_pt) = shown.get(&new).copied() else {
            return Err(Error::fail(format!(
                "today's history has no bounds for {new}: {:?}",
                listed(&ns)
            )));
        };
        let Some(img_pt) = image else {
            return Err(Error::fail(format!(
                "today's history shows {:?}, top to bottom",
                listed(&ns)
            )));
        };
        if shown.contains_key("null") || img_pt.1 < new_pt.1 {
            return Err(Error::fail(format!(
                "today's history shows {:?}, top to bottom",
                listed(&ns)
            )));
        }
        let mut ns_after = ns;
        let mut shown_after = shown;
        if !shown_after.contains_key(&old) {
            self.drv
                .adb
                .input_swipe(img_pt.0, img_pt.1, img_pt.0, new_pt.1, 600)?;
            thread::sleep(Duration::from_millis(1500));
            ns_after = self.drv.nodes()?;
            shown_after = ns_after
                .iter()
                .filter_map(|n| n.center().map(|c| (n.label().to_string(), c)))
                .collect();
        }
        let image2 = IMAGE_CLIP.iter().find_map(|i| shown_after.get(*i).copied());
        let old_pt = shown_after.get(&old).copied();
        let out_of_order = match (old_pt, image2) {
            (None, _) => true,
            (Some(op), Some(im)) => im.1 > op.1,
            (Some(_), None) => false,
        };
        if out_of_order {
            return Err(Error::fail(format!(
                "today's history shows {:?} after a scroll",
                listed(&ns_after)
            )));
        }
        Ok("both texts and the image, newest first".to_string())
    }

    fn quick_clip_secret(&mut self) -> Result<String> {
        self.drv.to_english()?;
        for kind in ["password", "private"] {
            let clip = format!("sebclip-secret-{}", now_ns());
            self.drv.open_field(None, Some(&clip), false)?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(Some(kind), None, false)?;
            thread::sleep(Duration::from_secs(2));
            let ns = self.drv.nodes()?;
            if ns.iter().any(|n| QUICK_CLIP.contains(&n.label())) {
                return Err(Error::fail(format!(
                    "the quick clip is offered in a {kind} field"
                )));
            }
        }
        Ok("not offered in password or private fields".to_string())
    }

    fn set_mode(&mut self, label: &str) -> Result<Bounds> {
        self.drv.open_field(None, None, false)?;
        self.drv.action(MODES_ACTION)?;
        self.drv.tap_label(&[label], 10)?;
        self.drv.open_field(None, None, false)?;
        self.drv.frame_now()
    }

    fn types_letters(&mut self) -> Result<()> {
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("ok")?;
        let text = self.drv.field_text()?;
        if !text.eq_ignore_ascii_case("ok") {
            return Err(Error::fail(format!("typing ok gave {text:?}")));
        }
        Ok(())
    }

    fn modes_one_handed(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let res = (|| -> Result<String> {
            let f = self.set_mode("One-handed")?;
            let w = self.drv.screen_width()?;
            let fw = f.width() as f64;
            if !(0.7 * w as f64 <= fw && fw <= 0.9 * w as f64)
                || fw <= 0.7 * w as f64
                || fw >= 0.9 * w as f64
            {
                return Err(Error::fail(format!(
                    "the keys are {} px wide of {w}",
                    f.width()
                )));
            }
            self.drv.screenshot("one-handed.png")?;
            self.types_letters()?;
            Ok(format!("keys {} of {w} px, typing works", f.width()))
        })();
        let cleanup = self.set_mode("Standard").map(|_| ());
        finish_with_cleanup(res, cleanup)
    }

    fn caps_lock(&mut self) -> Result<String> {
        self.drv.open_field(None, None, false)?;
        let shift = wait_for(
            "Shift",
            || {
                let ns = self.drv.nodes()?;
                Ok(ns
                    .iter()
                    .find(|n| matches!(n.label(), "Shift" | "Shift on"))
                    .and_then(|n| n.center()))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        self.drv.monkey_taps(&[shift, shift], 100)?;
        thread::sleep(Duration::from_secs(1));
        let ns = self.drv.nodes()?;
        if !ns.iter().any(|n| n.label() == "Caps lock") {
            return Err(Error::fail(
                "a double tap on Shift (auto-capital on) didn't lock it",
            ));
        }
        self.drv.type_fast("ab", 300)?;
        let text = self.drv.field_text()?;
        if text != "AB" {
            return Err(Error::fail(format!(
                "typed ab with caps lock; the field shows {text:?}"
            )));
        }
        self.drv.open_field(None, None, false)?;
        thread::sleep(Duration::from_secs(1));
        let ns2 = self.drv.nodes()?;
        if ns2.iter().any(|n| n.label() == "Caps lock") {
            return Err(Error::fail("caps lock stayed on in a new field"));
        }
        Ok(format!(
            "double tap -> Caps lock, ab -> {text:?}; a new field ends it"
        ))
    }

    fn shift_cancels_capital(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        wait_for(
            "Shift on (the field's capital)",
            || {
                let ns = self.drv.nodes()?;
                Ok(ns.iter().any(|n| n.label() == "Shift on").then_some(()))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        self.drv.tap_key("Shift on")?;
        let ns = self.drv.nodes()?;
        let mut labels: Vec<String> = ns.iter().map(|n| n.label().to_string()).collect();
        labels.sort();
        labels.dedup();
        if !labels.iter().any(|l| l == "Shift") || labels.iter().any(|l| l == "Q") {
            return Err(Error::fail(format!(
                "Shift tapped at the start: the keys still show capitals ({:?})",
                first_n(&labels, 12)
            )));
        }
        self.drv.type_text("hi. there ")?;
        self.drv.tap_key("Shift")?;
        self.drv.type_text("now")?;
        let text = self.drv.field_text()?;
        if text != "hi. There Now" {
            return Err(Error::fail(format!(
                "Shift (cancel), hi. there, Shift, now -> {text:?}, not 'hi. There Now'"
            )));
        }
        Ok(format!("-> {text:?}"))
    }

    fn modes_split(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let res = (|| -> Result<String> {
            self.set_mode("Split")?;
            let k = self.drv.key_spots()?;
            let gap = k.get("y").ok_or_else(|| Error::fail("no y key"))?.0
                - k.get("t").ok_or_else(|| Error::fail("no t key"))?.0;
            let unit = k.get("w").ok_or_else(|| Error::fail("no w key"))?.0
                - k.get("q").ok_or_else(|| Error::fail("no q key"))?.0;
            if gap < 2 * unit {
                return Err(Error::fail(format!(
                    "t and y are {gap} px apart, a key is {unit}"
                )));
            }
            self.drv.screenshot("split.png")?;
            self.types_letters()?;
            Ok(format!("t to y {gap} px, a key {unit} px"))
        })();
        let cleanup = self.set_mode("Standard").map(|_| ());
        finish_with_cleanup(res, cleanup)
    }

    fn modes_floating(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let res = (|| -> Result<String> {
            let f = self.set_mode("Floating")?;
            let w = self.drv.screen_width()?;
            if (f.width() as f64) >= 0.9 * w as f64 {
                return Err(Error::fail(format!(
                    "the floating keyboard is {} px wide of {w}",
                    f.width()
                )));
            }
            self.types_letters()?;
            Ok(format!("{} of {w} px wide, typing works", f.width()))
        })();
        let cleanup = self.set_mode("Standard").map(|_| ());
        finish_with_cleanup(res, cleanup)
    }

    fn modes_height(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        let before = self.drv.frame_now()?.height();
        self.drv.open_field(None, None, false)?;
        self.drv.action(MODES_ACTION)?;
        self.drv.tap_label(RESIZE, 10)?;
        self.drv.tap_label(TALLER, 10)?;
        self.drv.tap_label(TALLER, 10)?;
        self.drv.open_field(None, None, false)?;
        let after = self.drv.frame_now()?.height();
        self.drv.open_field(None, None, false)?;
        self.drv.action(MODES_ACTION)?;
        self.drv.tap_label(RESIZE, 10)?;
        self.drv.tap_label(SHORTER, 10)?;
        self.drv.tap_label(SHORTER, 10)?;
        self.drv.open_field(None, None, false)?;
        let back = self.drv.frame_now()?.height();
        if (after as f64) <= (before as f64) * 1.05 {
            return Err(Error::fail(format!(
                "two taps on Taller: {before} -> {after} px"
            )));
        }
        if (back - before).abs() > 4 {
            return Err(Error::fail(format!(
                "two taps on Shorter didn't bring {before} px back: {back}"
            )));
        }
        Ok(format!("{before} -> {after} -> {back} px"))
    }

    fn swipe_space_cursor(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("good day ")?;
        let k = self.drv.key_spots()?;
        let unit = require_spot(&k, "w")?.0 - require_spot(&k, "q")?.0;
        self.drv.swipe_key("Space", -2 * unit)?;
        self.drv.type_text("x")?;
        let got = self.drv.field_text()?;
        if got.ends_with('x') || !got.contains('x') {
            return Err(Error::fail(format!("after the swipe, x went to {got:?}")));
        }
        Ok(format!("-> {got:?}"))
    }

    fn swipe_delete_words(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("one two three")?;
        let k = self.drv.key_spots()?;
        let unit = require_spot(&k, "w")?.0 - require_spot(&k, "q")?.0;
        self.drv
            .swipe_key("Delete", -((1.6 * unit as f64) as i32))?;
        let got = self.drv.field_text()?;
        let lower = got.to_lowercase();
        if lower.contains("three") || lower.contains("two") || !lower.starts_with("one") {
            return Err(Error::fail(format!(
                "after the swipe the field shows {got:?}"
            )));
        }
        Ok(format!("-> {got:?}"))
    }

    fn slide_to_letter(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let k = self.drv.key_spots()?;
        let (qx, y) = require_spot(&k, "q")?;
        let (wx, _) = require_spot(&k, "w")?;
        let (ex, _) = require_spot(&k, "e")?;
        let edge = (qx + wx) / 2;
        let dp = self.drv.screen_density()?;
        type SlideCase<'a> = (&'a str, i32, Vec<i32>, &'a str, i32, &'a str);
        let cases: Vec<SlideCase<'_>> = vec![
            (
                "q -> w",
                qx,
                (1..5).map(|i| qx + (wx - qx) * i / 4).collect(),
                "0",
                wx,
                "w",
            ),
            (
                "w -> e, held",
                wx,
                (1..5).map(|i| wx + (ex - wx) * i / 4).collect(),
                "1.5",
                ex,
                "3",
            ),
            (
                "q, lifted 12 dp past its edge",
                qx,
                vec![edge + (7.0 * dp).round() as i32],
                "0",
                edge + (12.0 * dp).round() as i32,
                "w",
            ),
        ];
        let mut got = Vec::new();
        for (name, down, moves, hold, up, want) in cases {
            self.drv.open_field(None, None, false)?;
            let path: String = moves
                .iter()
                .map(|x| format!("input motionevent MOVE {x} {y}"))
                .collect::<Vec<_>>()
                .join("; ");
            let cmd = format!(
                "input motionevent DOWN {down} {y}; {path}; sleep {hold}; input motionevent UP {up} {y}"
            );
            self.drv.adb.shell(&[&cmd])?;
            thread::sleep(Duration::from_millis(1500));
            self.drv.settle(30)?;
            let text = self.drv.field_text()?;
            let entry = format!("{name} typed {text:?}");
            if text.to_lowercase() != want {
                return Err(Error::fail(format!(
                    "{entry}, not {want:?}; {}",
                    got.join("; ")
                )));
            }
            got.push(entry);
        }
        Ok(got.join("; "))
    }

    fn swipe_delete_cjk(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let mut got = Vec::new();
        for (text, left) in [
            ("我们今天去公园", "我们今天去"),
            ("今日は良い天気です", "今日は良い天気"),
        ] {
            self.drv.open_field(None, Some(text), false)?;
            wait_for(
                "the quick clip",
                || {
                    let ns = self.drv.nodes()?;
                    Ok(ns
                        .iter()
                        .any(|n| QUICK_CLIP.contains(&n.label()))
                        .then_some(()))
                },
                10,
                Duration::from_secs(1),
            )?;
            self.drv.tap_label(QUICK_CLIP, 10)?;
            let k = self.drv.key_spots()?;
            let unit = require_spot(&k, "w")?.0 - require_spot(&k, "q")?.0;
            self.drv
                .swipe_key("Delete", -((0.6 * unit as f64) as i32))?;
            let after = self.drv.field_text()?;
            if after != left {
                return Err(Error::fail(format!(
                    "a word's swipe on {text:?} left {after:?}, not {left:?}"
                )));
            }
            got.push(format!("-> {after:?}"));
        }
        Ok(got.join(" and "))
    }

    fn floating_after_resize(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let wm = self.drv.adb.shell(&["wm", "size"])?;
        let re = Regex::new(r"Physical size: (\d+)x(\d+)").unwrap();
        let cap = re
            .captures(&wm)
            .ok_or_else(|| Error::fail(format!("no Physical size in {wm}")))?;
        let w: i32 = cap[1]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen width in wm size: {e}")))?;
        let h: i32 = cap[2]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen height in wm size: {e}")))?;
        let res = (|| -> Result<String> {
            self.set_mode("Floating")?;
            let ns = self.drv.nodes()?;
            let handle_pt = ns
                .iter()
                .find(|n| n.label() == MOVE_KEYBOARD)
                .and_then(|n| n.center())
                .ok_or_else(|| Error::fail("Move keyboard handle not found"))?;
            self.drv
                .adb
                .input_swipe(handle_pt.0, handle_pt.1, handle_pt.0, 0, 800)?;
            thread::sleep(Duration::from_secs(1));
            let short = h * 2 / 3;
            let sz = format!("{w}x{short}");
            self.drv.adb.shell(&["wm", "size", &sz])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let ns2 = self.drv.nodes()?;
            let handle = ns2
                .iter()
                .find(|n| n.label() == MOVE_KEYBOARD)
                .and_then(|n| n.bounds);
            let f = self
                .drv
                .keyboard_frame
                .ok_or_else(|| Error::fail("no keyboard frame"))?;
            let Some(hb) = handle else {
                return Err(Error::fail(format!(
                    "in a {short} px screen the handle is at None, the keys end at {} px",
                    f.bottom
                )));
            };
            if hb.top < 0 || f.bottom > short {
                return Err(Error::fail(format!(
                    "in a {short} px screen the handle is at Some({}), the keys end at {} px",
                    hb.top, f.bottom
                )));
            }
            self.types_letters()?;
            Ok(format!(
                "handle at {} px, keys end at {} of {short} px, typing works",
                hb.top, f.bottom
            ))
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.drv.adb.shell(&["wm", "size", "reset"]));
        thread::sleep(Duration::from_secs(3));
        cleanup.record(self.set_mode("Standard"));
        finish_with_cleanup(res, cleanup.into_result())
    }

    fn talkback_reaches(&self, framed: bool) -> Result<()> {
        let shown = self.drv.important_labels()?;
        let has_corner = shown.contains(RESIZE_CORNER);
        let has_space = SPACE_LABELS.iter().any(|l| shown.contains(*l));
        if has_corner != framed || has_space == framed {
            let mut interesting: Vec<&str> = SPACE_LABELS
                .iter()
                .copied()
                .chain(std::iter::once(RESIZE_CORNER))
                .filter(|l| shown.contains(*l))
                .collect();
            interesting.sort_unstable();
            return Err(Error::fail(format!(
                "with the resize frame {}, TalkBack's tree has {interesting:?}",
                if framed { "up" } else { "gone" }
            )));
        }
        Ok(())
    }

    fn resize_floating(&mut self, swipes: &[(&str, (i32, i32))]) -> Result<Bounds> {
        let (w, h) = self.drv.screen_size()?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(MODES_ACTION)?;
        self.drv.tap_label(RESIZE, 10)?;
        wait_for(
            "the resize corner",
            || self.drv.node(RESIZE_CORNER),
            10,
            Duration::from_secs(1),
        )?;
        self.talkback_reaches(true)?;
        for &(start, (dx, dy)) in swipes {
            let corner = wait_for(
                "the resize corner",
                || Ok(self.drv.node(RESIZE_CORNER)?.and_then(|n| n.center())),
                10,
                Duration::from_secs(1),
            )?;
            let f = self
                .drv
                .keyboard_frame
                .ok_or_else(|| Error::fail("no keyboard frame"))?;
            let (x, y) = if start == "corner" {
                corner
            } else {
                (f.left + f.width() / 6, f.top + f.height() / 5)
            };
            let to_x = (x + dx).clamp(0, w - 1);
            let to_y = (y + dy).clamp(0, h - 1);
            self.drv.adb.input_swipe(x, y, to_x, to_y, 1500)?;
            thread::sleep(Duration::from_secs(1));
        }
        if let Err(e) = self.drv.tap_label(APPLY, 10) {
            let _ = self.drv.screenshot("resize-without-apply.png");
            return Err(e);
        }
        self.drv.frame_now()
    }

    fn bottom_row_whole(&mut self, window: i32) -> Result<Bounds> {
        let b = self.drv.node_bounds()?;
        let space = SPACE_LABELS.iter().find_map(|l| b.get(*l).copied());
        let above = b.get("Delete").copied();
        let symbols = b.get("Symbols").copied();
        let tall = above.map(|a| a.height());
        match (above, symbols, space, tall) {
            (Some(_), Some(sym), Some(sp), Some(t))
                if ![sym, sp]
                    .iter()
                    .any(|k| k.bottom > window || (k.height() - t).abs() > 2) =>
            {
                Ok(sp)
            }
            _ => Err(Error::fail(format!(
                "in a {window} px window the bottom row isn't whole: Delete {above:?}, Symbols {symbols:?}, Space {space:?}"
            ))),
        }
    }

    fn rotate(&self, quarter: i32) -> Result<()> {
        self.drv
            .adb
            .shell(&["settings", "put", "system", "accelerometer_rotation", "0"])?;
        let qs = quarter.to_string();
        self.drv
            .adb
            .shell(&["settings", "put", "system", "user_rotation", &qs])?;
        let want = format!("mRotation=ROTATION_{}", quarter * 90);
        wait_for(
            &format!("the screen to turn to {want}"),
            || {
                let dump = self.drv.adb.shell(&["dumpsys", "window", "displays"])?;
                Ok(dump.contains(&want).then_some(()))
            },
            10,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(3));
        Ok(())
    }

    fn tap_reset(&mut self) -> Result<()> {
        self.set_mode("Floating")?;
        self.drv.action(MODES_ACTION)?;
        self.drv.tap_label(RESIZE, 10)?;
        self.drv.tap_label(RESET, 10)?;
        self.drv.tap_label(APPLY, 10)?;
        Ok(())
    }

    fn floating_resize(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let auto = self
            .drv
            .adb
            .shell(&["settings", "get", "system", "accelerometer_rotation"])?
            .trim()
            .to_string();
        let turned = self
            .drv
            .adb
            .shell(&["settings", "get", "system", "user_rotation"])?
            .trim()
            .to_string();
        let uimode_out = self.drv.adb.shell(&["cmd", "uimode", "night"])?;
        let uimode = uimode_out
            .rsplit(':')
            .next()
            .unwrap_or("no")
            .trim()
            .to_string();

        let res = (|| -> Result<String> {
            self.tap_reset()?;
            self.drv.open_field(None, None, false)?;
            let f1 = self.drv.frame_now()?;
            let f2 = self.resize_floating(&[("corner", (-200, -80))])?;
            if !(f2.width() < f1.width() - 150 && f2.height() < f1.height() - 40) {
                return Err(Error::fail(format!(
                    "the corner dragged by (-200, -80): keys {}x{} -> {}x{} px",
                    f1.width(),
                    f1.height(),
                    f2.width(),
                    f2.height()
                )));
            }
            self.drv.restart_app()?;
            let after_restart = self.drv.frame_now()?;
            self.rotate(1)?;
            self.drv.open_field(None, None, false)?;
            let land = self.drv.frame_now()?;
            self.rotate(0)?;
            self.drv.open_field(None, None, false)?;
            let back = self.drv.frame_now()?;
            for (name, f3) in [("the restart", after_restart), ("landscape and back", back)] {
                if (f3.width() - f2.width()).abs() > 4 || (f3.height() - f2.height()).abs() > 4 {
                    return Err(Error::fail(format!(
                        "after {name} the keys are {}x{} px, not {}x{}",
                        f3.width(),
                        f3.height(),
                        f2.width(),
                        f2.height()
                    )));
                }
            }
            self.rotate(1)?;
            self.set_mode("Floating")?;
            self.rotate(0)?;
            let night = if uimode == "yes" { "no" } else { "yes" };
            let mut made_again = Vec::new();
            for (name, is_dark) in [("dark mode", true), ("a turn", false)] {
                self.drv.open_field(None, None, false)?;
                self.drv.action(MODES_ACTION)?;
                self.drv.tap_label(RESIZE, 10)?;
                wait_for(
                    "the resize corner",
                    || self.drv.node(RESIZE_CORNER),
                    10,
                    Duration::from_secs(1),
                )?;
                if is_dark {
                    self.drv.adb.shell(&["cmd", "uimode", "night", night])?;
                } else {
                    self.rotate(1)?;
                }
                thread::sleep(Duration::from_secs(3));
                let framed = self.drv.node(RESIZE_CORNER)?.is_some();
                self.talkback_reaches(framed)?;
                if framed {
                    self.drv.tap_label(APPLY, 10)?;
                    self.talkback_reaches(false)?;
                }
                made_again.push(format!(
                    "{} by {name}",
                    if framed { "kept" } else { "closed" }
                ));
            }
            self.set_mode("Standard")?;
            self.rotate(0)?;
            self.types_letters()?;
            Ok(format!(
                "keys {}x{} -> {}x{} px, kept after a restart and landscape (there {}x{}); the frame {}, TalkBack reaching the frame alone while it shows and the keys after; typing works",
                f1.width(),
                f1.height(),
                f2.width(),
                f2.height(),
                land.width(),
                land.height(),
                made_again.join(", ")
            ))
        })();

        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.drv.adb.shell(&["cmd", "uimode", "night", &uimode]));
        cleanup.record((|| -> Result<()> {
            self.rotate(1)?;
            self.set_mode("Standard")?;
            self.rotate(0)?;
            self.tap_reset()?;
            self.set_mode("Standard")?;
            Ok(())
        })());
        let user_rot = if matches!(turned.as_str(), "0" | "1" | "2" | "3") {
            turned.as_str()
        } else {
            "0"
        };
        let accel = if matches!(auto.as_str(), "0" | "1") {
            auto.as_str()
        } else {
            "0"
        };
        cleanup.record(self.drv.adb.shell(&[
            "settings",
            "put",
            "system",
            "user_rotation",
            user_rot,
        ]));
        cleanup.record(self.drv.adb.shell(&[
            "settings",
            "put",
            "system",
            "accelerometer_rotation",
            accel,
        ]));

        finish_with_cleanup(res, cleanup.into_result())
    }

    fn floating_short_window(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let (w, h) = self.drv.screen_size()?;
        let res = (|| -> Result<String> {
            self.tap_reset()?;
            let f1 = self.resize_floating(&[("keys", (-w, -h)), ("corner", (w, h))])?;
            let (wide, tall) = (f1.width(), f1.height());
            let (small, short) = (w * 2 / 3, h / 2);
            let sz = format!("{small}x{short}");
            self.drv.adb.shell(&["wm", "size", &sz])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let space = self.bottom_row_whole(short)?;
            let f2 = self
                .drv
                .keyboard_frame
                .ok_or_else(|| Error::fail("no keyboard frame"))?;
            let handle = self.drv.node(MOVE_KEYBOARD)?.and_then(|n| n.bounds);
            if handle.map(|b| b.top < 0).unwrap_or(true)
                || f2.height() >= tall
                || f2.width() > small
            {
                return Err(Error::fail(format!(
                    "keys {wide}x{tall} px; in a {small}x{short} px window {}x{} px, the handle at {:?}",
                    f2.width(),
                    f2.height(),
                    handle.map(|b| b.top)
                )));
            }
            self.drv.screenshot("floating-short-window.png")?;
            self.types_letters()?;

            self.resize_floating(&[("corner", (w, 0)), ("corner", (0, h))])?;
            self.drv.adb.shell(&["wm", "size", "reset"])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let f3 = self.drv.frame_now()?;
            if (f3.height() - tall).abs() > 4 || (f3.width() - wide).abs() > 4 {
                return Err(Error::fail(format!(
                    "after Wider and Taller at a {small}x{short} px window's edges, the full window shows {}x{} px, not the saved {wide}x{tall}",
                    f3.width(),
                    f3.height()
                )));
            }

            self.drv.adb.shell(&["wm", "size", &sz])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let f4 = self.resize_floating(&[("corner", (-150, 0))])?;
            if f4.width() > f2.width() - 100 {
                return Err(Error::fail(format!(
                    "the corner dragged 150 px left: keys {} -> {} px wide",
                    f2.width(),
                    f4.width()
                )));
            }
            self.drv.adb.shell(&["wm", "size", "reset"])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let f5 = self.drv.frame_now()?;
            if (f5.height() - tall).abs() > 4 || (f5.width() - f4.width()).abs() > 4 {
                return Err(Error::fail(format!(
                    "back in the full window the keys are {}x{} px, not {}x{tall}",
                    f5.width(),
                    f5.height(),
                    f4.width()
                )));
            }

            let dp = self.drv.screen_density()?;
            let tiny = (280.0 * dp).round() as i32;
            let least = (48.0 * dp).round() as i32 - 2;
            let tiny_sz = format!("{w}x{tiny}");
            self.drv.adb.shell(&["wm", "size", &tiny_sz])?;
            thread::sleep(Duration::from_secs(3));
            let tiny_res = (|| -> Result<(i32, Bounds)> {
                self.set_mode("Floating")?;
                self.drv.open_field(None, None, false)?;
                self.drv.action(MODES_ACTION)?;
                let b = self.drv.node_bounds()?;
                let h_b = b.get(MOVE_KEYBOARD).copied();
                let fl_b = b.get("Floating").copied();
                let sp_any: Vec<Bounds> = SPACE_LABELS
                    .iter()
                    .filter_map(|l| b.get(*l).copied())
                    .collect();
                if !sp_any.is_empty()
                    || h_b.map(|x| x.top < 0).unwrap_or(true)
                    || fl_b.map(|x| x.bottom > tiny).unwrap_or(true)
                {
                    return Err(Error::fail(format!(
                        "in a {tiny} px window with Keyboard Modes open: the handle {h_b:?}, Floating {fl_b:?}, Space {sp_any:?} (the keys should step aside)"
                    )));
                }
                self.drv.screenshot("floating-tiny-window.png")?;
                self.drv.open_field(None, None, false)?;
                let tiny_space = self.bottom_row_whole(tiny)?;
                let tiny_keys = self
                    .drv
                    .keyboard_frame
                    .ok_or_else(|| Error::fail("no keyboard frame in tiny window"))?
                    .height();
                self.drv.screenshot("floating-tiny-window-keys.png")?;
                if tiny_keys < least {
                    return Err(Error::fail(format!(
                        "in a {tiny} px window the keys are {tiny_keys} px tall, under the {least} px the window leaves them"
                    )));
                }
                self.types_letters()?;
                Ok((tiny_keys, tiny_space))
            })();
            let tiny_cleanup = self.set_mode("Standard").map(|_| ());
            let (tiny_keys, tiny_space) = finish_with_cleanup(tiny_res, tiny_cleanup)?;
            Ok(format!(
                "keys {wide}x{tall} px; {}x{} px within a {small}x{short} px window (Space {space:?}), typing works; after Wider and Taller at its edges {}x{} px in the full window; narrowed there to {} px, then {}x{} px in the full window; in {tiny} px the keys aside under Keyboard Modes, then {tiny_keys} px with Space {tiny_space:?}, typing works",
                f2.width(),
                f2.height(),
                f3.width(),
                f3.height(),
                f4.width(),
                f5.width(),
                f5.height()
            ))
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.drv.adb.shell(&["wm", "size", "reset"]));
        thread::sleep(Duration::from_secs(3));
        cleanup.record(self.tap_reset());
        cleanup.record(self.set_mode("Standard"));
        finish_with_cleanup(res, cleanup.into_result())
    }

    fn globe_list_narrow(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let (w, _) = self.drv.screen_size()?;
        let labels = ["English", "中文 (拼音)", "日本語", "Other keyboards"];
        let res = (|| -> Result<String> {
            self.tap_reset()?;
            self.resize_floating(&[("corner", (-w, 0))])?;
            self.drv.open_field(None, None, false)?;
            let handle = wait_for(
                "the move handle",
                || Ok(self.drv.node(MOVE_KEYBOARD)?.and_then(|n| n.center())),
                10,
                Duration::from_secs(1),
            )?;
            self.drv
                .adb
                .input_swipe(handle.0, handle.1, handle.0, 0, 800)?;
            thread::sleep(Duration::from_secs(1));
            let mut got = Vec::new();
            for mode in ["floating", "one-handed"] {
                if mode == "one-handed" {
                    self.set_mode("One-handed")?;
                }
                self.drv.open_field(None, None, false)?;
                self.drv.nodes()?;
                let f = self
                    .drv
                    .keyboard_frame
                    .ok_or_else(|| Error::fail("no keyboard frame"))?;
                let at = self.drv.globe_spot()?;
                self.drv.adb.input_motionevent("DOWN", at.0, at.1, true)?;
                let bounds_res = (|| -> Result<HashMap<String, Bounds>> {
                    thread::sleep(Duration::from_secs(1));
                    let b = self.drv.node_bounds()?;
                    self.drv
                        .screenshot(&format!("modes-globe-list-{mode}.png"))?;
                    Ok(b)
                })();
                let _ = self.drv.adb.input_motionevent("UP", at.0, at.1, false);
                let bounds = bounds_res?;
                if !self.drv.in_english()? {
                    return Err(Error::fail(format!(
                        "{mode}: letting go on the globe changed the language"
                    )));
                }
                let rows: Vec<Option<Bounds>> =
                    labels.iter().map(|k| bounds.get(*k).copied()).collect();
                let heights: Vec<i32> = rows.iter().filter_map(|r| r.map(|b| b.height())).collect();
                let min_h = heights.iter().copied().min().unwrap_or(0) as f64;
                let max_h = heights.iter().copied().max().unwrap_or(0) as f64;
                let out_of_bounds = rows.iter().any(|r| {
                    r.map(|b| b.left < f.left - 2 || b.right > f.right + 2 || b.top < 0)
                        .unwrap_or(true)
                });
                if rows.iter().any(Option::is_none) || min_h < 0.9 * max_h || out_of_bounds {
                    let map: Vec<(&str, Option<Bounds>)> = labels.into_iter().zip(rows).collect();
                    return Err(Error::fail(format!(
                        "{mode}: keys {}..{} px wide; the list's rows {map:?}",
                        f.left, f.right
                    )));
                }
                let Some(r0) = rows[0] else {
                    return Err(Error::fail(format!(
                        "{mode}: missing first row in globe list"
                    )));
                };
                got.push(format!(
                    "{mode}: keys {}..{}, rows {}..{} from y {}",
                    f.left, f.right, r0.left, r0.right, r0.top
                ));
                thread::sleep(Duration::from_secs(1));
            }
            Ok(got.join("; "))
        })();
        let cleanup = self.set_mode("Standard").map(|_| ());
        finish_with_cleanup(res, cleanup)
    }

    fn floating_narrowest(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let (w, _) = self.drv.screen_size()?;
        let dp = self.drv.screen_density()?;
        let narrowest = (144.0 * dp).round() as i32;
        let res = (|| -> Result<String> {
            self.tap_reset()?;
            self.drv.open_field(None, None, false)?;
            self.drv.action(MODES_ACTION)?;
            self.drv.tap_label(RESIZE, 10)?;
            let corner_pt = wait_for(
                "the resize corner",
                || Ok(self.drv.node(RESIZE_CORNER)?.and_then(|n| n.center())),
                10,
                Duration::from_secs(1),
            )?;
            self.drv
                .adb
                .input_swipe(corner_pt.0, corner_pt.1, 0, corner_pt.1, 1500)?;
            thread::sleep(Duration::from_secs(1));
            let bounds = self.drv.node_bounds()?;
            let corner = bounds.get(RESIZE_CORNER).copied();
            let reset = bounds.get("Reset").copied();
            let apply = bounds.get("Apply").copied();
            let right = corner.map(|c| c.right);
            let left = right.map(|r| r - narrowest);
            let least = 40.0 * dp - 2.0;
            let bad = match (corner, reset, apply, left, right) {
                (Some(c), Some(r), Some(a), Some(l), Some(ri)) => {
                    let any_bad = [r, a].iter().any(|b| {
                        b.left < l
                            || b.right > ri
                            || b.bottom > c.bottom
                            || (b.width().min(b.height()) as f64) < least
                    });
                    let disjoint = r.bottom <= a.top || r.right <= a.left;
                    any_bad || !disjoint
                }
                _ => true,
            };
            if bad {
                return Err(Error::fail(format!(
                    "in a frame from x {left:?} to {right:?}, Reset is {reset:?} and Apply {apply:?}"
                )));
            }
            self.drv.screenshot("floating-narrowest.png")?;
            self.drv.tap_label(&["Apply"], 10)?;
            if self.drv.node(RESIZE_CORNER)?.is_some() {
                return Err(Error::fail("Apply didn't end the resize"));
            }
            self.drv.screenshot("floating-narrowest-keys.png")?;
            let f1 = self.drv.frame_now()?;
            if ((f1.width() - narrowest).abs() as f64) > 0.1 * narrowest as f64 {
                return Err(Error::fail(format!(
                    "the narrowest keys are {} px, not about {narrowest}",
                    f1.width()
                )));
            }
            self.types_letters()?;
            self.drv.open_field(None, None, false)?;
            self.drv.action(MODES_ACTION)?;
            self.drv.tap_label(RESIZE, 10)?;
            self.drv.tap_label(&["Reset"], 10)?;
            self.drv.tap_label(&["Apply"], 10)?;
            let f2 = self.drv.frame_now()?;
            if ((f2.width() as f64 - 0.85 * w as f64).abs()) > 0.05 * w as f64 {
                return Err(Error::fail(format!(
                    "Reset at the narrowest width left the keys {} px wide, not about {:.0}",
                    f2.width(),
                    0.85 * w as f64
                )));
            }
            Ok(format!(
                "keys {} px wide (144 dp is {narrowest}), Reset {:?} and Apply {:?} inside, typing works; Reset there: {} px",
                f1.width(),
                reset,
                apply,
                f2.width()
            ))
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.tap_reset());
        cleanup.record(self.set_mode("Standard"));
        finish_with_cleanup(res, cleanup.into_result())
    }

    fn floating_resize_edge(&mut self) -> Result<String> {
        self.drv.to_english()?;
        let (w, h) = self.drv.screen_size()?;
        let res = (|| -> Result<String> {
            self.tap_reset()?;
            self.drv.open_field(None, None, false)?;
            let f1 = self.drv.frame_now()?;
            let f2 = self.resize_floating(&[("keys", (-w, 0)), ("corner", (w, h))])?;
            if f2.left < 0
                || f2.right > w
                || f2.bottom > h
                || !(f2.width() > f1.width() && f2.height() > f1.height())
            {
                return Err(Error::fail(format!(
                    "keys at ({}, {}, {}, {}) -> ({}, {}, {}, {}) on a {w}x{h} screen",
                    f1.left, f1.top, f1.right, f1.bottom, f2.left, f2.top, f2.right, f2.bottom
                )));
            }
            let narrow = w * 2 / 3;
            let sz = format!("{narrow}x{h}");
            self.drv.adb.shell(&["wm", "size", &sz])?;
            thread::sleep(Duration::from_secs(3));
            self.drv.open_field(None, None, false)?;
            let f3 = self.drv.frame_now()?;
            if f3.left < 0 || f3.right > narrow || f3.bottom > h {
                return Err(Error::fail(format!(
                    "in a {narrow} px wide screen the keys are at ({}, {}, {}, {})",
                    f3.left, f3.top, f3.right, f3.bottom
                )));
            }
            self.types_letters()?;
            Ok(format!(
                "keys {}x{} -> {}x{} px within {w}x{h}; {} px wide in a {narrow} px screen, typing works",
                f1.width(),
                f1.height(),
                f2.width(),
                f2.height(),
                f3.width()
            ))
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.drv.adb.shell(&["wm", "size", "reset"]));
        thread::sleep(Duration::from_secs(3));
        cleanup.record(self.tap_reset());
        cleanup.record(self.set_mode("Standard"));
        finish_with_cleanup(res, cleanup.into_result())
    }

    fn picked_suggestion_period(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("this")?;
        wait_for(
            "This in the bar",
            || {
                let ns = self.drv.nodes()?;
                Ok(self
                    .drv
                    .candidates(&ns)
                    .iter()
                    .any(|c| c == "This")
                    .then_some(()))
            },
            15,
            Duration::from_secs(1),
        )?;
        let ns = self.drv.nodes()?;
        let (bar_top, bar_bottom) = self
            .drv
            .bar_row(&ns)
            .ok_or_else(|| Error::fail("no suggestion bar"))?;
        let pt = ns
            .iter()
            .filter(|n| n.label() == "This")
            .filter_map(|n| n.center())
            .find(|&(_, y)| bar_top < y && y < bar_bottom)
            .ok_or_else(|| Error::fail("This not in bar"))?;
        self.drv.adb.input_tap(pt.0, pt.1)?;
        thread::sleep(Duration::from_millis(1500));
        self.drv.type_text(".")?;
        let text = self.drv.field_text()?;
        if text != "This. " {
            return Err(Error::fail(format!(
                "this, This tapped, then . -> {text:?}, not 'This. '"
            )));
        }
        Ok(format!("-> {text:?}"))
    }

    fn shortcut_offered(bar: &[String]) -> Option<String> {
        if bar.len() < 2
            || bar[0].to_lowercase() != SHORTCUT_PHRASE
            || bar[1].to_lowercase() != SHORTCUT
        {
            Some(format!(
                "{SHORTCUT} -> {:?}, not {SHORTCUT_PHRASE:?} first",
                first_n(bar, 3)
            ))
        } else {
            None
        }
    }

    fn personal_word_en(&mut self) -> Result<String> {
        self.drv.adb.root(&format!(
            "content insert --uri {WORDS} --bind word:s:zorblax --bind locale:s:en_US --bind frequency:i:250 --bind appid:i:0"
        ))?;
        self.drv.adb.root(&format!(
            "content insert --uri {WORDS} --bind word:s:'{SHORTCUT_PHRASE}' --bind shortcut:s:{SHORTCUT} --bind locale:s:en_US --bind frequency:i:250 --bind appid:i:0"
        ))?;
        let res = (|| -> Result<(Vec<String>, Vec<String>)> {
            self.drv.to_english()?;
            let got = self.drv.candidates_for("zorbl", false, None)?;
            let shortcut = self.drv.candidates_for(SHORTCUT, false, None)?;
            Ok((got, shortcut))
        })();
        let del_res = self
            .drv
            .adb
            .root(&format!(
                "content delete --uri {WORDS} --where \"word='zorblax' OR word='{SHORTCUT_PHRASE}'\""
            ))
            .map(|_| ());
        let (got, shortcut) = finish_with_cleanup(res, del_res)?;
        if !got.iter().any(|c| c.eq_ignore_ascii_case("zorblax")) {
            return Err(Error::fail(format!(
                "zorbl -> {:?}, without the personal word zorblax",
                first_n(&got, 6)
            )));
        }
        if let Some(err) = Self::shortcut_offered(&shortcut) {
            return Err(Error::fail(err));
        }
        Ok(format!(
            "zorbl -> {:?}; {SHORTCUT} -> {:?}",
            first_n(&got, 6),
            first_n(&shortcut, 3)
        ))
    }

    fn backspace_reverts(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("i saw teh ")?;
        let got = self.drv.field_text()?;
        if got != "I saw the " {
            return Err(Error::fail(format!(
                "typed 'i saw teh ' -> {got:?}, not corrected"
            )));
        }
        self.drv.tap_key("Delete")?;
        let reverted = self.drv.field_text()?;
        if reverted != "I saw teh" {
            return Err(Error::fail(format!(
                "Delete after 'I saw the ' -> {reverted:?}, not 'I saw teh'"
            )));
        }
        self.drv.type_text("cat")?;
        let got2 = self.drv.field_text()?;
        if got2 != "I saw teh cat" {
            return Err(Error::fail(format!("then cat -> {got2:?}")));
        }
        Ok(format!("the -> {reverted:?} -> {got2:?}"))
    }

    fn reopen_word(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("i like cats ")?;
        self.drv.tap_key("Delete")?;
        let got = wait_for(
            "suggestions for cats",
            || {
                let ns = self.drv.nodes()?;
                let c = self.drv.candidates(&ns);
                Ok((!c.is_empty()).then_some(c))
            },
            10,
            Duration::from_secs(1),
        )?;
        let pick = got
            .iter()
            .find(|c| !c.eq_ignore_ascii_case("cats"))
            .cloned()
            .ok_or_else(|| Error::fail(format!("Delete into cats -> bar {got:?}")))?;
        self.drv.tap_candidate(&pick)?;
        self.drv.settle(30)?;
        let text = self.drv.field_text()?;
        if text != format!("I like {pick} ") {
            return Err(Error::fail(format!(
                "cats reopened, {pick} tapped -> {text:?}"
            )));
        }
        for _ in 0..3 {
            self.drv.adb.input_keyevent("KEYCODE_DPAD_LEFT", true)?;
        }
        thread::sleep(Duration::from_millis(1500));
        let inside = wait_for(
            &format!("suggestions for {pick}"),
            || {
                let ns = self.drv.nodes()?;
                let c = self.drv.candidates(&ns);
                Ok((!c.is_empty()).then_some(c))
            },
            10,
            Duration::from_secs(1),
        )?;
        let other = inside
            .iter()
            .find(|c| !c.eq_ignore_ascii_case(&pick))
            .cloned()
            .ok_or_else(|| Error::fail(format!("cursor into {pick} -> bar {inside:?}")))?;
        self.drv.tap_candidate(&other)?;
        self.drv.settle(30)?;
        let moved = self.drv.field_text()?;
        if moved != format!("I like {other} ") {
            return Err(Error::fail(format!(
                "cursor into {pick}, {other} tapped -> {moved:?}"
            )));
        }
        Ok(format!(
            "cats -> {:?} -> {text:?}; inside -> {:?} -> {moved:?}",
            first_n(&got, 3),
            first_n(&inside, 3)
        ))
    }

    fn emoji_suggestion(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_text("pizza")?;
        let got = wait_for(
            "🍕 in the bar",
            || {
                let ns = self.drv.nodes()?;
                let c = self.drv.candidates(&ns);
                Ok(c.iter().any(|x| x == "🍕").then_some(c))
            },
            15,
            Duration::from_secs(1),
        )?;
        self.drv.tap_candidate("🍕")?;
        self.drv.settle(30)?;
        let text = self.drv.field_text()?;
        if text != "🍕" {
            return Err(Error::fail(format!("pizza, 🍕 tapped -> {text:?}")));
        }
        Ok(format!(
            "pizza -> {:?}, tapped -> {text:?}",
            first_n(&got, 3)
        ))
    }

    fn settings_action(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(None, None, false)?;
        self.drv.action(ALL_ACTIONS)?;
        self.drv.tap_label(SETTINGS_ACTION, 10)?;
        wait_for(
            "the settings to open",
            || {
                let dump = self.drv.adb.shell(&["dumpsys activity activities"])?;
                Ok(dump
                    .lines()
                    .any(|line| {
                        line.contains("ResumedActivity")
                            && line.contains("settings.SettingsActivity")
                    })
                    .then_some(()))
            },
            10,
            Duration::from_secs(1),
        )?;
        self.drv.adb.input_keyevent("KEYCODE_BACK", true)?;
        Ok("All Actions, Settings -> SettingsActivity".to_string())
    }

    fn custom_enter_action(&mut self) -> Result<String> {
        self.drv.to_english()?;
        self.drv.open_field(Some("action"), None, false)?;
        self.drv.type_text("hi")?;
        let spots = self.drv.key_spots()?;
        let &(ex, ey) = spots.get("Enter").ok_or_else(|| {
            let mut keys: Vec<&String> = spots.keys().collect();
            keys.sort();
            Error::fail(format!("no Enter key among {keys:?}"))
        })?;
        self.drv.adb.input_tap(ex, ey)?;
        wait_for(
            "the field's action",
            || Ok((self.drv.field_text()? == "action 42").then_some(())),
            10,
            Duration::from_secs(1),
        )?;
        Ok("Enter -> performEditorAction(42)".to_string())
    }

    fn enter_commits_conversion(&mut self) -> Result<String> {
        self.drv.to_japanese()?;
        self.drv.type_keys("watashihagakuseidesu")?;
        self.drv.tap_key("Space")?;
        let ns = self.drv.nodes()?;
        let got = self.drv.candidates(&ns);
        if got.first().map(String::as_str) != Some("私は") {
            return Err(Error::fail(format!(
                "watashihagakuseidesu, Space: the bar {:?}: the first segment isn't 私は",
                first_n(&got, 3)
            )));
        }
        self.drv.tap_key("Enter")?;
        let text = self.drv.field_text()?;
        let left = wait_for(
            "the bar after Enter",
            || {
                let ns2 = self.drv.nodes()?;
                let c = self.drv.candidates(&ns2);
                Ok((c != got).then_some(c))
            },
            10,
            Duration::from_secs(1),
        )?;
        if text != "私は学生です" || left.iter().any(|c| c == "学生です") {
            return Err(Error::fail(format!(
                "Space -> {:?}, Enter: the field shows {text:?}, the bar {:?}",
                first_n(&got, 3),
                first_n(&left, 3)
            )));
        }
        Ok(format!(
            "Space -> {:?}, Enter -> {text:?}",
            first_n(&got, 3)
        ))
    }

    fn hw_typing(&mut self, to_zh: bool, text: &str) -> Result<String> {
        if to_zh {
            self.drv.to_chinese()?;
        } else {
            self.drv.to_japanese()?;
        }
        self.drv.open_field(None, None, false)?;
        let keycodes: Vec<String> = text
            .chars()
            .map(|ch| format!("KEYCODE_{}", ch.to_ascii_uppercase()))
            .collect();
        let mut args: Vec<&str> = vec!["input", "keyboard", "keyevent"];
        for kc in &keycodes {
            args.push(kc.as_str());
        }
        self.drv.adb.shell(&args)?;
        thread::sleep(Duration::from_millis(1500));
        self.drv.settle(30)?;
        let got = self.drv.field_text()?;
        let ns = self.drv.nodes()?;
        let bar = self.drv.candidates(&ns);
        if got != text {
            return Err(Error::fail(format!(
                "hardware keys {text} -> field {got:?}, bar {:?}",
                first_n(&bar, 5)
            )));
        }
        Ok(format!(
            "hardware keys {text} -> field {got:?}, bar {:?}",
            first_n(&bar, 5)
        ))
    }

    fn en_failure_visible(&mut self) -> Result<String> {
        let english = format!("/data/user/0/{PKG}/files/english");
        let error = "can't open the English learned words";
        let res = (|| -> Result<(String, Vec<String>)> {
            self.drv.to_english()?;
            self.drv.stop_keyboard()?;
            self.drv
                .adb
                .root(&format!("rm -rf {english} && touch {english}"))?;
            self.drv.adb.logcat_clear()?;
            self.drv.open_field(None, None, false)?;
            self.drv.type_keys("th")?;
            let line = wait_for(
                "the error in the system log",
                || {
                    let log = self.drv.logcat()?;
                    Ok(log.lines().find(|l| l.contains(error)).map(str::to_string))
                },
                30,
                Duration::from_secs(1),
            )?;
            let ns = self.drv.nodes()?;
            let got = self.drv.candidates(&ns);
            let field = edit_text(&ns);
            if !field.eq_ignore_ascii_case("th") {
                return Err(Error::fail(format!("with the error, th typed {field:?}")));
            }
            Ok((line, got))
        })();
        let mut cleanup = CleanupErrors::default();
        cleanup.record(self.drv.stop_keyboard());
        cleanup.record(self.drv.adb.root(&format!("rm -f {english}")));
        let (line, got) = finish_with_cleanup(res, cleanup.into_result())?;
        self.drv.adb.logcat_clear()?;
        self.drv.open_field(None, None, false)?;
        self.drv.type_keys("th")?;
        thread::sleep(Duration::from_secs(3));
        if self.drv.logcat()?.contains(error)
            || self
                .drv
                .adb
                .root(&format!("ls -d {english}"))?
                .trim()
                .is_empty()
        {
            return Err(Error::fail("the folder is still missing after the restart"));
        }
        let short_line = line
            .split_once("sebtype: ")
            .map(|(_, r)| r)
            .unwrap_or(&line);
        Ok(format!(
            "logged {short_line:?}; typing went on ({:?}); fine after the restart",
            first_n(&got, 3)
        ))
    }

    fn zh_search_waits(&mut self) -> Result<String> {
        self.keep_clipboard()?;
        self.fresh_in_english()?;
        let ns = wait_for(
            "the keyboard",
            || {
                let ns = self.drv.nodes()?;
                Ok((!KeyboardDriver::keys(&ns).is_empty()).then_some(ns))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        let field_keys = KeyboardDriver::keys(&ns);
        let space = ns
            .iter()
            .find(|n| SPACE_LABELS.contains(&n.label()))
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("Space key not found"))?;
        self.drv.action(CLIPBOARD_ACTION)?;
        self.drv.tap_label(CLIPBOARD_SEARCH, 10)?;
        let ns2 = wait_for(
            "the keyboard",
            || {
                let ns = self.drv.nodes()?;
                Ok((!KeyboardDriver::keys(&ns).is_empty()).then_some(ns))
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        let k = KeyboardDriver::keys(&ns2);
        let close = ns2
            .iter()
            .find(|n| CLOSE_SEARCH.contains(&n.label()))
            .and_then(|n| n.center())
            .ok_or_else(|| Error::fail("Close search button not found"))?;
        let pts = [
            require_char_key(&k, 'n')?,
            require_char_key(&k, 'i')?,
            close,
            require_char_key(&field_keys, 'n')?,
            require_char_key(&field_keys, 'i')?,
        ];
        self.burst_into_chinese(&pts)?;
        let re_setup = Regex::new(SET_UP_RE).unwrap();
        wait_for(
            "Chinese to be set up",
            || Ok(re_setup.is_match(&self.drv.logcat()?).then_some(())),
            30,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(1));
        self.drv.adb.input_tap(space.0, space.1)?;
        let text = wait_for(
            "the field to show what was typed",
            || {
                let t = self.drv.field_text()?;
                Ok((!t.is_empty()).then_some(t))
            },
            10,
            Duration::from_secs(1),
        )
        .unwrap_or_default();
        let took = self.setup_took()?;
        let waited = self.keys_waited()?;
        let ns3 = self.drv.nodes()?;
        let bar = self.drv.candidates(&ns3);
        self.drv.to_english()?;
        if text != "你" {
            return Err(Error::fail(format!(
                "ni in the search, close, ni while Rime started ({took}), then Space: field {text:?}, bar {:?}",
                first_n(&bar, 6)
            )));
        }
        let Some(w) = waited else {
            return Err(Error::fail(format!(
                "no key waited for Rime ({took}): the burst didn't overlap its start"
            )));
        };
        Ok(format!(
            "ni in the search, close, ni while Rime started ({took}, {w} keys waited), then Space -> field 你"
        ))
    }

    // --- update-from-futo-app helpers ---

    fn tap_space_old(&self) -> Result<()> {
        let f = self
            .drv
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame for tap_space"))?;
        let x = f.center_x();
        let y = self.drv.row_y(f, 3.0);
        self.drv.adb.input_tap(x, y)?;
        thread::sleep(Duration::from_secs(1));
        Ok(())
    }

    fn learn_japanese(&mut self) -> Result<String> {
        self.drv.to_japanese()?;
        let got = self.drv.candidates_for(JA_CODE, false, None)?;
        if got.len() < 3 {
            return Err(Error::fail(format!("{JA_CODE} -> {got:?}")));
        }
        let pick = got[2].clone();
        self.drv.tap_candidate(&pick)?;
        self.drv.to_japanese()?;
        let after = self.drv.candidates_for(JA_CODE, false, None)?;
        if after.first().map(String::as_str) != Some(pick.as_str()) {
            return Err(Error::fail(format!(
                "picked {pick} for {JA_CODE}; next {JA_CODE} -> {:?}",
                first_n(&after, 5)
            )));
        }
        Ok(pick)
    }

    fn tap_row(&mut self, label: &str, timeout: u64) -> Result<()> {
        let pt = wait_for(
            label,
            || {
                let ns = self.drv.nodes()?;
                Ok(find_settings_row(&ns, label).and_then(|n| n.center()))
            },
            timeout,
            Duration::from_secs(1),
        )?;
        self.drv.adb.input_tap(pt.0, pt.1)?;
        thread::sleep(Duration::from_secs(1));
        Ok(())
    }

    fn scroll_to(&mut self, label: &str) -> Result<()> {
        for _ in 0..4 {
            let ns = self.drv.nodes()?;
            if find_settings_row(&ns, label).is_some() {
                return Ok(());
            }
            self.drv.adb.input_swipe(540, 1700, 540, 900, 400)?;
            thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    fn shown_on(&self, label: &str) -> Result<Option<bool>> {
        let xml = self.drv.adb.uiautomator_dump(false, false)?;
        let ns = parse_uiautomator_xml(&xml)?;
        Ok(is_row_checked(&ns, label))
    }

    fn options_shown(
        &mut self,
        settings: &str,
        paths: &[&[&str]],
        tap: bool,
    ) -> Result<Vec<(Vec<String>, Option<bool>)>> {
        let mut shown = Vec::new();
        for path in paths {
            self.drv.adb.am_start(settings, &[])?;
            for &label in &path[..path.len() - 1] {
                self.scroll_to(label)?;
                self.tap_row(label, 10)?;
            }
            let last = path[path.len() - 1];
            self.scroll_to(last)?;
            if tap {
                self.tap_row(last, 10)?;
            }
            let state = self.shown_on(last)?;
            shown.push((path.iter().map(|s| (*s).to_string()).collect(), state));
        }
        Ok(shown)
    }

    fn set_old_options(&mut self, paths: &[&[&str]]) -> Result<OptionDump> {
        let shown = self.options_shown(OLD_SETTINGS, paths, true)?;
        self.drv.adb.shell(&["am", "force-stop", PKG])?;
        let data = format!("/data/user/0/{PKG}");
        let stored = if self.drv.root_available {
            self.drv.adb.root(&format!(
                "cat {data}/shared_prefs/*.xml; strings {data}/files/datastore/settings.preferences_pb; cat {data}/files/sebtype.conf"
            ))?
        } else {
            format!("(files not read: no root shell) on the screen: {shown:?}")
        };
        Ok((stored, shown))
    }

    fn old_files(&self, path: &str) -> Result<Vec<String>> {
        let out = self
            .drv
            .adb
            .root(&format!("ls /data/user/0/{PKG}/{path} 2>/dev/null; true"))?;
        Ok(out.split_whitespace().map(str::to_string).collect())
    }

    fn update_from_futo_app(&mut self) -> Result<String> {
        let main_apk = self
            .main_apk
            .clone()
            .ok_or_else(|| Error::skip("needs MAIN_APK, the FUTO-based app's last release"))?;
        let _ = self.drv.adb.shell_unchecked(&["ime", "reset"]);
        self.drv.set_old_mode(true);

        let res = (|| -> Result<String> {
            self.drv.adb.uninstall(PKG)?;
            self.drv.adb.install(&main_apk, false)?;
            wait_for(
                "the old app to be listed",
                || {
                    let imes = self.drv.adb.shell(&["ime", "list", "-a", "-s"])?;
                    Ok(imes.contains(IME).then_some(()))
                },
                30,
                Duration::from_secs(1),
            )?;
            self.drv.adb.shell(&["ime", "enable", IME])?;
            self.drv.adb.shell(&["ime", "set", IME])?;
            self.drv.adb.logcat_clear()?;
            self.drv.open_field(None, None, false)?;
            self.drv.tap_globe()?;
            self.wait_set_up(240)?;

            let lh_cands = self.drv.candidates_for("lh", true, None)?;
            let zh_word = lh_cands
                .iter()
                .skip(2)
                .find(|w| {
                    w.as_str() != "灵魂"
                        && w.as_str() != "厉害"
                        && w.chars().next().map(is_han).unwrap_or(false)
                })
                .ok_or_else(|| {
                    Error::fail(format!(
                        "no suitable lh candidate after 灵魂/厉害 in {lh_cands:?}"
                    ))
                })?
                .clone();
            self.learn_lower_candidate(Some(&zh_word))?;
            let ja = self.learn_japanese()?;

            for _ in 0..2 {
                self.drv.open_field(None, None, false)?;
                let ns = self.drv.nodes()?;
                if self.drv.chip(&ns).is_some() {
                    self.drv.tap_globe()?;
                }
                self.drv.type_keys(EN_WORD)?;
                self.tap_space_old()?;
            }
            let typed = self.drv.field_text()?;

            if self.drv.root_available {
                self.drv.adb.root(&format!(
                    "content insert --uri {WORDS} --bind word:s:'{SHORTCUT_PHRASE}' --bind shortcut:s:{SHORTCUT} --bind locale:s:en_US --bind frequency:i:250 --bind appid:i:0"
                ))?;
                self.drv.open_field(None, None, false)?;
                self.drv.type_keys(SHORTCUT)?;
                self.drv.screenshot("380-old-shortcut.png")?;
                self.tap_space_old()?;
                let old_space = self.drv.field_text()?;
                println!("the old app: a space after {SHORTCUT} typed {old_space:?}");
                if old_space.to_lowercase() != format!("{SHORTCUT} ") {
                    return Err(Error::fail(format!(
                        "the old app's space after {SHORTCUT} typed {old_space:?}"
                    )));
                }
            }
            self.drv.adb.input_keyevent("KEYCODE_BACK", false)?;
            let old_dir = format!("/data/user/0/{PKG}");
            let history = "files/UserHistoryDictionary.en_US.dict";
            if self.drv.root_available {
                if wait_for(
                    &format!("the old app to save {EN_WORD}"),
                    || {
                        let out = self
                            .drv
                            .adb
                            .root(&format!("grep -rlaF {EN_WORD} {old_dir}/{history}; true"))?;
                        Ok((!out.trim().is_empty()).then_some(()))
                    },
                    30,
                    Duration::from_secs(1),
                )
                .is_err()
                {
                    return Err(Error::fail(format!(
                        "the old app saved no {EN_WORD} in its history; the field had {typed:?}"
                    )));
                }
            } else {
                thread::sleep(Duration::from_secs(30));
            }

            let paths: &[&[&str]] = &[
                &["Languages", "Autocorrect"],
                &["Languages", "Emoji suggestions"],
                &["Languages", "Fuzzy Pinyin", "z = zh"],
            ];
            let (options, old_shown) = self.set_old_options(paths)?;
            println!("the old app stored:\n{options}");
            let old_vals: Vec<Option<bool>> = old_shown.iter().map(|(_, v)| *v).collect();
            if old_vals != [Some(false), Some(false), Some(true)] {
                return Err(Error::fail(format!(
                    "the old app's settings show {old_shown:?} after the taps"
                )));
            }
            self.drv.adb.shell(&["ime", "set", IME])?;
            let chosen = self
                .drv
                .adb
                .shell(&["settings", "get", "secure", "default_input_method"])?
                .trim()
                .to_string();
            if chosen != IME {
                return Err(Error::fail(format!(
                    "the old app isn't the chosen keyboard before the update: {chosen}"
                )));
            }
            let datastore = format!("{old_dir}/files/datastore/settings.preferences_pb");
            let before: HashSet<String> = if self.drv.root_available {
                self.drv
                    .adb
                    .root(&format!("strings {datastore}"))?
                    .split_whitespace()
                    .map(str::to_string)
                    .collect()
            } else {
                HashSet::new()
            };

            self.drv.adb.logcat_clear()?;
            self.drv.adb.install(&self.apk, true)?;
            self.drv.set_old_mode(false);
            wait_for(
                "the update's keyboard to be listed",
                || {
                    let imes = self.drv.adb.shell(&["ime", "list", "-a", "-s"])?;
                    Ok(imes.contains(IME).then_some(()))
                },
                30,
                Duration::from_secs(1),
            )?;
            let enabled = self
                .drv
                .adb
                .shell(&["ime", "list", "-s"])?
                .split_whitespace()
                .any(|i| i == IME);
            let chosen_after = self
                .drv
                .adb
                .shell(&["settings", "get", "secure", "default_input_method"])?
                .trim()
                .to_string();
            if !enabled || chosen_after != IME {
                return Err(Error::fail(format!(
                    "after the update SebType is {}, the keyboard in use {chosen_after}",
                    if enabled { "enabled" } else { "not enabled" }
                )));
            }
            if self.drv.open_field(None, None, false).is_err() {
                self.drv.open_field(None, None, false)?;
            }
            self.wait_set_up(240)?;

            self.drv.to_chinese()?;
            let fuzzy = self.drv.candidates_for(FUZZY_CODE, false, None)?;
            if !first_n(&fuzzy, 3).iter().any(|c| c == FUZZY_WORD) {
                return Err(Error::fail(format!(
                    "z = zh doesn't reach Rime: {FUZZY_CODE} -> {:?}",
                    first_n(&fuzzy, 5)
                )));
            }

            if !self.drv.root_available {
                let new_shown = self.options_shown(SETTINGS, paths, false)?;
                if new_shown != old_shown {
                    return Err(Error::fail(format!(
                        "options changed in the update: before {old_shown:?}, after {new_shown:?}"
                    )));
                }
            } else {
                let leftover = self.old_files(history)?;
                if !leftover.is_empty() {
                    return Err(Error::fail(format!(
                        "English's old history left in place: {leftover:?}"
                    )));
                }
                let futo_record: HashSet<&str> =
                    ["General", "Chinese", "Japanese"].into_iter().collect();
                let after_strings: HashSet<String> = self
                    .drv
                    .adb
                    .root(&format!("strings {datastore}"))?
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                let mut lost: Vec<&String> = before
                    .iter()
                    .filter(|s| !futo_record.contains(s.as_str()) && !after_strings.contains(*s))
                    .collect();
                lost.sort();
                if before.is_empty() || !lost.is_empty() {
                    return Err(Error::fail(format!(
                        "the options' file lost {:?}",
                        &lost[..lost.len().min(10)]
                    )));
                }
                let stored = self.drv.adb.root(&format!(
                    "cat /data/user/0/{PKG}/files/sebtype.conf /data/user/0/{PKG}/files/rime/user/rime_ice.custom.yaml; \
                     strings /data/user/0/{PKG}/files/datastore/settings.preferences_pb"
                ))?;
                println!("the new app has:\n{stored}");
                let mut missing = Vec::new();
                if !stored.contains("derive/^zh/z/") {
                    missing.push("z = zh");
                }
                if !stored.contains("pref_key_auto_correction") {
                    missing.push("autocorrect off");
                }
                if !missing.is_empty() {
                    return Err(Error::fail(format!(
                        "options lost in the update: {}",
                        missing.join(", ")
                    )));
                }
            }

            self.drv.to_english()?;
            let en = self.drv.candidates_for(&EN_WORD[..5], false, None)?;
            if !en.iter().any(|c| c.eq_ignore_ascii_case(EN_WORD)) {
                return Err(Error::fail(format!(
                    "after the update {} -> {:?}, without the old app's {EN_WORD}",
                    &EN_WORD[..5],
                    first_n(&en, 5)
                )));
            }
            let shortcut = if self.drv.root_available {
                let s = self.drv.candidates_for(SHORTCUT, false, None)?;
                if let Some(err) = Self::shortcut_offered(&s) {
                    return Err(Error::fail(format!("after the update: {err}")));
                }
                s
            } else {
                vec!["not checked (no root shell)".to_string()]
            };

            self.drv.to_chinese()?;
            let zh = self.expect_first("lh", &zh_word)?;
            self.drv.to_japanese()?;
            let got = self.drv.candidates_for(JA_CODE, false, None)?;
            if got.first().map(String::as_str) != Some(ja.as_str()) {
                return Err(Error::fail(format!(
                    "after the update {JA_CODE} -> {:?}, not {ja} first",
                    first_n(&got, 5)
                )));
            }

            // Learning off, from a fresh install of today's app
            self.drv.set_old_mode(true);
            self.drv.adb.uninstall(PKG)?;
            self.drv.adb.install(&main_apk, false)?;
            wait_for(
                "the old app to be listed",
                || {
                    let imes = self.drv.adb.shell(&["ime", "list", "-a", "-s"])?;
                    Ok(imes.contains(IME).then_some(()))
                },
                30,
                Duration::from_secs(1),
            )?;
            self.drv.adb.shell(&["ime", "enable", IME])?;
            self.drv.adb.shell(&["ime", "set", IME])?;
            let learning: &[&[&str]] = &[&["Privacy", "Learn from my typing"]];
            let (options2, old_shown2) = self.set_old_options(learning)?;
            println!("the old app stored:\n{options2}");
            self.drv.adb.shell(&["ime", "set", IME])?;
            self.drv.adb.install(&self.apk, true)?;
            self.drv.set_old_mode(false);
            if !self.drv.root_available {
                let new_shown2 = self.options_shown(SETTINGS, learning, false)?;
                if old_shown2.first().map(|(_, v)| *v) != Some(Some(false))
                    || new_shown2 != old_shown2
                {
                    return Err(Error::fail(format!(
                        "learning off: the old app showed {old_shown2:?}, the update {new_shown2:?}"
                    )));
                }
            } else {
                wait_for(
                    "the app to start after the update",
                    || {
                        let pid = self.drv.adb.shell_unchecked(&["pidof", PKG])?;
                        Ok((!pid.trim().is_empty()).then_some(()))
                    },
                    120,
                    Duration::from_secs(1),
                )?;
                let re_learn = Regex::new(r"\[Learning\]\s*On=false").unwrap();
                if wait_for(
                    "learning off in sebtype.conf",
                    || {
                        let conf = self
                            .drv
                            .adb
                            .root(&format!("cat {old_dir}/files/sebtype.conf; true"))?;
                        Ok(re_learn.is_match(&conf).then_some(()))
                    },
                    15,
                    Duration::from_secs(1),
                )
                .is_err()
                {
                    let conf = self
                        .drv
                        .adb
                        .root(&format!("cat {old_dir}/files/sebtype.conf; true"))?;
                    return Err(Error::fail(format!(
                        "learning off lost in the update: sebtype.conf has {conf:?}"
                    )));
                }
            }

            Ok(format!(
                "SebType still enabled and in use after the update; {zh}; {FUZZY_CODE} -> {:?}; {JA_CODE} -> {:?}; {} -> {:?}; {SHORTCUT} -> {:?}; options kept; learning off kept",
                first_n(&fuzzy, 3),
                first_n(&got, 3),
                &EN_WORD[..5],
                first_n(&en, 3),
                first_n(&shortcut, 3)
            ))
        })();

        // Always clean up and leave a fresh install of APK for settings.py after this check.
        let mut cleanup = CleanupErrors::default();
        if self.drv.root_available {
            cleanup.record(self.drv.adb.root(&format!(
                "content delete --uri {WORDS} --where \"word='{SHORTCUT_PHRASE}'\""
            )));
        }
        self.drv.set_old_mode(false);
        cleanup.record((|| -> Result<()> {
            self.drv.adb.uninstall(PKG)?;
            self.drv.adb.install(&self.apk, false)?;
            wait_for(
                "the new keyboard to be listed",
                || {
                    let imes = self.drv.adb.shell(&["ime", "list", "-a", "-s"])?;
                    Ok(imes.contains(IME).then_some(()))
                },
                30,
                Duration::from_secs(1),
            )?;
            self.drv.adb.shell(&["ime", "enable", IME])?;
            self.drv.adb.shell(&["ime", "set", IME])?;
            Ok(())
        })());

        finish_with_cleanup(res, cleanup.into_result())
    }
}

/// Runs the Chinese (plus Japanese, English, keyboard modes, and optional FUTO update) emulator suite.
pub fn run(
    serial: &str,
    apk: &Path,
    bumped_apk: &Path,
    field_apk: &Path,
    results_path: &Path,
    logdir: &Path,
    main_apk: Option<&Path>,
) -> Result<()> {
    let prefixes = parse_prefixes(&std::env::var("SEBTYPE_CHECKS").unwrap_or_default());
    let repeat: usize = std::env::var("SEBTYPE_REPEAT")
        .ok()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let root_available = std::env::var("SEBTYPE_ROOT")
        .map(|v| v == "1")
        .unwrap_or(true);

    let specs = check_specs();
    let wanted = resolve_wanted(&specs, &prefixes, "chinese-run");

    let mut runner = CheckRunner::new(
        results_path.to_path_buf(),
        logdir.join("check-times.txt"),
        logdir.to_path_buf(),
        prefixes,
        repeat,
        wanted,
    )?;

    if runner.is_empty_selection() {
        return Ok(());
    }

    let adb = Adb::new(serial, Some(logdir.join("test-chinese.log")));
    adb.install(field_apk, true)?;
    let adb_for_logcat = adb.clone();

    let mut suite = ChineseSuite {
        drv: KeyboardDriver::new(adb, logdir.to_path_buf(), root_available),
        apk: apk.to_path_buf(),
        bumped_apk: bumped_apk.to_path_buf(),
        main_apk: main_apk.map(Path::to_path_buf),
        learned: None,
    };

    macro_rules! run_chk {
        ($name:expr, $needs:expr, |$passed:ident| $body:expr) => {
            runner.run_check($name, $needs, Some(&adb_for_logcat), |$passed| $body)?;
        };
        ($name:expr, $needs:expr, $body:expr) => {
            runner.run_check($name, $needs, Some(&adb_for_logcat), |_| $body)?;
        };
    }

    run_chk!("first-install", &[], suite.fresh_install());
    run_chk!(
        "fresh-nothing-external",
        &["first-install"],
        suite.nothing_external()
    );
    run_chk!(
        "ranh",
        &["first-install"],
        suite.expect_first("ranh", "然后")
    );
    run_chk!("lh-in-bar", &["first-install"], suite.lh_in_top());
    run_chk!("dan-cut-cell", &["first-install"], suite.dan_cut_cell());
    run_chk!(
        "dan-before-dang",
        &["first-install"],
        suite.dan_before_dang()
    );
    run_chk!("fast-typing-zh", &["ranh"], suite.fast_typing_zh());
    run_chk!("rq-date", &["first-install"], suite.rq_date());
    run_chk!(
        "hm-pinned",
        &["first-install"],
        suite.expect_first("hm", "后面")
    );
    run_chk!(
        "typo-corrected",
        &["first-install"],
        suite.expect_first("xoaoshi", "小时")
    );
    run_chk!(
        "learn-picked-word",
        &["lh-in-bar"],
        suite.learn_lower_candidate(None)
    );
    run_chk!(
        "zh-model-typo",
        &["first-install"],
        suite.expect_model_first("zheshioxiede", "这是我写的")
    );
    run_chk!(
        "zh-model-sentence",
        &["first-install"],
        suite.expect_model_first("buyaoxiawoa", "不要吓我啊")
    );
    run_chk!(
        "zh-model-split-word",
        &["first-install"],
        suite.split_word_after_context()
    );
    run_chk!(
        "zh-model-correction",
        &["first-install"],
        suite.correction_on_first_page()
    );
    run_chk!(
        "zh-model-context-after-idle-stop",
        &["zh-model-typo"],
        suite.model_context_after_idle_stop()
    );
    run_chk!(
        "learned-after-restart",
        &["learn-picked-word"],
        suite.learned_survives_restart()
    );
    run_chk!(
        "password-after-restart",
        &["ranh"],
        suite.password_after_restart()
    );
    run_chk!(
        "password-plain",
        &["first-install"],
        suite.password_plain("password")
    );
    run_chk!("pin-plain", &["first-install"], suite.pin_plain());
    run_chk!("pad-number", &["first-install"], suite.pad_types("number"));
    run_chk!("pad-pin", &["first-install"], suite.pad_types("pin"));
    run_chk!("pad-phone", &["first-install"], suite.pad_types("phone"));
    run_chk!("pad-date", &["first-install"], suite.pad_types("date"));
    run_chk!("pad-time", &["first-install"], suite.pad_types("time"));
    run_chk!(
        "pad-datetime",
        &["first-install"],
        suite.pad_types("datetime")
    );
    run_chk!("pad-globe", &["first-install"], suite.pad_globe());
    run_chk!(
        "visible-password-plain",
        &["first-install"],
        suite.password_plain("visible-password")
    );
    run_chk!(
        "private-no-learning",
        &["first-install"],
        suite.no_learning_in("private", "wm")
    );
    run_chk!(
        "url-no-learning",
        &["first-install"],
        suite.no_learning_in("url", "wm")
    );
    run_chk!(
        "normal-still-learns",
        &["first-install"],
        suite.normal_still_learns("wm")
    );
    run_chk!(
        "failure-visible",
        &["first-install"],
        suite.failure_is_visible()
    );
    run_chk!(
        "failure-recovers",
        &["failure-visible"],
        suite.failure_recovers()
    );
    run_chk!(
        "recovery-keeps-learned",
        &["failure-recovers", "learn-picked-word"],
        {
            let w = suite
                .learned
                .clone()
                .ok_or_else(|| Error::fail("no learned word recorded"))?;
            suite.expect_first("lh", &w)
        }
    );
    run_chk!(
        "update-redeploys",
        &["first-install"],
        suite.update_over_itself()
    );
    run_chk!(
        "update-keeps-chinese",
        &["update-redeploys"],
        suite.expect_first("ranh", "然后")
    );
    run_chk!(
        "update-keeps-learned",
        &["update-redeploys", "learn-picked-word"],
        {
            let w = suite
                .learned
                .clone()
                .ok_or_else(|| Error::fail("no learned word recorded"))?;
            suite.expect_first("lh", &w)
        }
    );
    run_chk!("zh-hant-on", &["first-install"], suite.traditional_on());
    run_chk!(
        "zh-hant-after-restart",
        &["zh-hant-on"],
        suite.traditional_after_restart()
    );
    run_chk!("zh-hant-off", &["first-install"], |passed| {
        suite.traditional_off(passed)
    });

    run_chk!("ja-chip", &["first-install"], suite.drv.to_japanese());
    run_chk!(
        "ja-katakana-candidate",
        &["ja-chip"],
        suite.katakana_candidate()
    );
    run_chk!("ja-katakana-mode", &["ja-chip"], suite.katakana_mode());
    run_chk!(
        "ja-new-field-resets",
        &["ja-chip"],
        suite.new_field_resets()
    );
    run_chk!("ja-undo-conversion", &["ja-chip"], suite.undo_conversion());
    run_chk!(
        "ja-undo-after-cursor-move",
        &["ja-chip"],
        suite.undo_after_cursor_move()
    );
    run_chk!(
        "ja-undo-after-paste",
        &["ja-chip"],
        suite.undo_after_paste()
    );
    run_chk!(
        "ja-undo-while-composing",
        &["ja-chip"],
        suite.undo_while_composing()
    );
    run_chk!("fast-typing-ja", &["ja-chip"], suite.fast_typing_ja());
    run_chk!(
        "ja-menu-has-no-zh-switch",
        &["ja-chip"],
        suite.no_switch_in_japanese()
    );
    run_chk!(
        "ja-cold-starts",
        &["ja-chip"],
        suite.cold_starts_in_japanese(10)
    );
    run_chk!(
        "ja-personal-word-after-restart",
        &["ja-chip"],
        suite.personal_word_after_restart()
    );
    run_chk!(
        "ja-unloads-when-idle",
        &["ja-chip"],
        suite.ja_unloads_when_idle()
    );
    run_chk!(
        "en-model-waits-for-letter",
        &["ja-chip"],
        suite.en_model_waits_for_letter()
    );
    run_chk!(
        "fast-typing-en",
        &["en-model-waits-for-letter"],
        suite.fast_typing_en()
    );
    run_chk!("zh-waits-for-zh", &["ja-chip"], suite.zh_waits_for_zh());

    run_chk!(
        "hw-typing-zh",
        &["first-install"],
        suite.hw_typing(true, "nihao")
    );
    run_chk!(
        "hw-typing-ja",
        &["first-install"],
        suite.hw_typing(false, "hashi")
    );
    run_chk!(
        "en-failure-visible",
        &["first-install"],
        suite.en_failure_visible()
    );
    run_chk!(
        "zh-globe-types-letters",
        &["ranh"],
        suite.globe_types_letters(true, "中")
    );
    run_chk!(
        "ja-globe-types-letters",
        &["ja-chip"],
        suite.globe_types_letters(false, "日")
    );
    run_chk!(
        "en-period-space-stays",
        &["first-install"],
        suite.typed_as(
            "open main .py see notebook .ipynb ",
            "Open main .py see notebook .ipynb "
        )
    );
    run_chk!(
        "en-sentence-capital",
        &["first-install"],
        suite.typed_as("hello. how", "Hello. How")
    );
    run_chk!(
        "en-picked-suggestion-period",
        &["first-install"],
        suite.picked_suggestion_period()
    );
    run_chk!("emoji-picks", &["first-install"], suite.emoji_picks());
    run_chk!(
        "caps-lock",
        &["en-model-waits-for-letter"],
        suite.caps_lock()
    );
    run_chk!(
        "en-shift-cancels-capital",
        &["first-install"],
        suite.shift_cancels_capital()
    );
    run_chk!(
        "en-double-space-period",
        &["first-install"],
        suite.typed_as("yes  then", "Yes. Then")
    );
    run_chk!(
        "en-personal-word",
        &["first-install"],
        suite.personal_word_en()
    );
    run_chk!(
        "en-backspace-reverts",
        &["first-install"],
        suite.backspace_reverts()
    );
    run_chk!("en-reopen-word", &["first-install"], suite.reopen_word());
    run_chk!(
        "en-emoji-suggestion",
        &["first-install"],
        suite.emoji_suggestion()
    );
    run_chk!(
        "settings-action",
        &["first-install"],
        suite.settings_action()
    );
    run_chk!(
        "custom-enter-action",
        &["first-install"],
        suite.custom_enter_action()
    );
    run_chk!(
        "ja-enter-commits-conversion",
        &["ja-chip"],
        suite.enter_commits_conversion()
    );
    run_chk!(
        "clipboard-paste",
        &["first-install"],
        suite.clipboard_paste()
    );
    run_chk!("quick-clip", &["first-install"], suite.quick_clip());
    run_chk!(
        "quick-clip-secret",
        &["first-install"],
        suite.quick_clip_secret()
    );
    run_chk!("emoji-search", &["first-install"], suite.emoji_search());
    run_chk!("emoji-ascii", &["first-install"], suite.emoji_ascii());
    run_chk!(
        "clipboard-search",
        &["first-install"],
        suite.clipboard_search()
    );
    run_chk!("zh-search-waits", &["ja-chip"], suite.zh_search_waits());
    run_chk!(
        "clipboard-image-paste",
        &["first-install"],
        suite.clipboard_image_paste()
    );
    run_chk!(
        "clipboard-today-image",
        &["first-install"],
        suite.clipboard_today_image()
    );
    run_chk!(
        "modes-one-handed",
        &["first-install"],
        suite.modes_one_handed()
    );
    run_chk!("modes-split", &["first-install"], suite.modes_split());
    run_chk!("modes-floating", &["first-install"], suite.modes_floating());
    run_chk!("modes-height", &["first-install"], suite.modes_height());
    run_chk!(
        "swipe-space-cursor",
        &["first-install"],
        suite.swipe_space_cursor()
    );
    run_chk!(
        "swipe-delete-words",
        &["first-install"],
        suite.swipe_delete_words()
    );
    run_chk!(
        "swipe-delete-cjk",
        &["first-install"],
        suite.swipe_delete_cjk()
    );
    run_chk!(
        "slide-to-letter",
        &["first-install"],
        suite.slide_to_letter()
    );
    run_chk!(
        "modes-floating-resized",
        &["first-install"],
        suite.floating_after_resize()
    );
    run_chk!(
        "modes-floating-resize",
        &["first-install"],
        suite.floating_resize()
    );
    run_chk!(
        "modes-floating-resize-edge",
        &["first-install"],
        suite.floating_resize_edge()
    );
    run_chk!(
        "modes-floating-short-window",
        &["first-install"],
        suite.floating_short_window()
    );
    run_chk!(
        "modes-floating-narrowest",
        &["first-install"],
        suite.floating_narrowest()
    );
    run_chk!(
        "modes-globe-list",
        &["first-install"],
        suite.globe_list_narrow()
    );

    if main_apk.is_some() {
        run_chk!("update-from-futo-app", &[], suite.update_from_futo_app());
    } else if runner.is_wanted("update-from-futo-app") {
        runner.record_result(
            "SKIP",
            "update-from-futo-app",
            "needs MAIN_APK, the FUTO-based app's last release",
        )?;
    }

    let _ = suite.drv.adb.input_keyevent("KEYCODE_BACK", false);
    Ok(())
}
