use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::adb::{wait_for, Adb, Error, Result};
use crate::ui::{
    edit_text, find_by_label, find_by_resource_id, parse_uiautomator_xml, Bounds, UiNode,
};

pub const PKG: &str = "dev.sebb.sebtype";
/// The keyboard keeps the FUTO-based app's service name, so an update from it stays selected (#262).
pub const IME: &str = "dev.sebb.sebtype/org.futo.inputmethod.latin.LatinIME";
pub const FRAME_ID_NEW: &str = "dev.sebb.sebtype:id/keyboard";
pub const FRAME_ID_OLD: &str = "dev.sebb.sebtype:id/main_keyboard_frame";
pub const FIELD: &str = "dev.sebb.sebtype.perffield/.PerfField";
pub const SETTINGS: &str = "dev.sebb.sebtype/.settings.SettingsActivity";
pub const OLD_SETTINGS: &str =
    "dev.sebb.sebtype/org.futo.inputmethod.latin.uix.settings.SettingsActivity";

pub const SPACE_LABELS: &[&str] = &["Space", "空格", "スペース"];
pub const FAILURE_NOTICES: &[&str] = &[
    "中文输入启动失败，点此重试",
    "Chinese input failed to start. Tap to retry",
];
pub const PREPARING: &[&str] = &["正在准备中文", "Preparing Chinese"];

pub const OPEN_BAR: &[&str] = &["Open Action Bar", "打开操作栏", "アクションバーを開く"];
pub const CLOSE_BAR: &[&str] = &["Close Action Bar", "关闭操作栏", "アクションバーを閉じる"];
pub const ALL_ACTIONS: &[&str] = &[
    "All Actions",
    "所有操作项",
    "アクションリスト",
    "すべての操作",
];
pub const BACK: &[&str] = &["Back", "返回", "戻る"];
pub const UNDO_ACTION: &[&str] = &["Undo", "撤销", "元に戻す"];
pub const PASTE_ACTION: &[&str] = &[
    "Paste from Clipboard",
    "从剪贴板粘贴",
    "クリップボードから貼り付け",
];
pub const EMOJI_ACTION: &[&str] = &["Emojis", "表情符号", "絵文字"];
pub const CLIPBOARD_ACTION: &[&str] = &["Clipboard Manager", "剪贴板管理器", "クリップボード"];
pub const MODES_ACTION: &[&str] = &["Keyboard Modes", "键盘模式", "キーボードモード"];
pub const KEEP_CLIPBOARD: &[&str] = &[
    "Keep clipboard history",
    "保留剪贴板历史",
    "クリップボード履歴を残す",
];
pub const QUICK_CLIP: &[&str] = &[
    "Paste copied text",
    "粘贴复制的文字",
    "コピーしたテキストを貼り付け",
];
pub const RESIZE: &[&str] = &["Resize Keyboard", "调整键盘大小", "キーボードのサイズ変更"];
pub const TALLER: &[&str] = &["Taller", "调高", "高く"];
pub const SHORTER: &[&str] = &["Shorter", "调低", "低く"];
pub const SEARCH: &[&str] = &["Search", "搜索", "検索"];
pub const CLIPBOARD_SEARCH: &[&str] = &["Search clipboard", "搜索剪贴板", "クリップボードを検索"];
pub const CLOSE_SEARCH: &[&str] = &["Close search", "关闭搜索", "検索を閉じる"];
pub const FACES: &[&str] = &["ASCII", "颜文字", "顔文字"];
pub const IMAGE_CLIP: &[&str] = &["Image", "图片", "画像"];
pub const QUICK_IMAGE: &[&str] = &[
    "Paste copied image",
    "粘贴复制的图片",
    "コピーした画像を貼り付け",
];
pub const SETTINGS_ACTION: &[&str] = &["Settings", "设置", "設定"];
pub const APPLY: &[&str] = &["Apply", "应用", "適用"];
pub const RESET: &[&str] = &["Reset", "重置", "初期化"];
pub const MOVE_KEYBOARD: &str = "Move keyboard";
pub const RESIZE_CORNER: &str = "Drag to resize";

/// Seconds to wait for the keyboard to come up on a busy emulator.
pub const KEYBOARD_WAIT_SECS: u64 = 60;

/// Shared keyboard driver encapsulating ADB, frame tracking, QWERTY geometry, candidate bar reading,
/// language switching, and field opening (reusable by `chinese` and future `settings`).
pub struct KeyboardDriver {
    pub adb: Adb,
    pub logdir: PathBuf,
    pub old_mode: bool,
    pub frame_id: String,
    pub keyboard_frame: Option<Bounds>,
    pub number_row: bool,
    pub root_available: bool,
    pub last_xml: String,
}

impl KeyboardDriver {
    pub fn new(adb: Adb, logdir: PathBuf, root_available: bool) -> Self {
        Self {
            adb,
            logdir,
            old_mode: false,
            frame_id: FRAME_ID_NEW.to_string(),
            keyboard_frame: None,
            number_row: false,
            root_available,
            last_xml: String::new(),
        }
    }

    /// Switches between the FUTO-based app (`old = true`) and the current SebType keyboard.
    pub fn set_old_mode(&mut self, old: bool) {
        self.old_mode = old;
        self.frame_id = if old {
            FRAME_ID_OLD.to_string()
        } else {
            FRAME_ID_NEW.to_string()
        };
    }

    /// Middle Y of a QWERTY row: 0..=2 are letter rows, 3 is the bottom row.
    pub fn row_y(&self, frame: Bounds, row: f64) -> i32 {
        let nr = if self.number_row { 0.9 } else { 0.0 };
        let h = (frame.bottom - frame.top) as f64 / (4.0 + nr);
        (frame.top as f64 + (nr + row + 0.5) * h) as i32
    }

    /// Synthesizes letter key nodes from keyboard frame bounds when keys aren't in the a11y tree.
    pub fn letter_keys(&self, frame: Bounds) -> Vec<UiNode> {
        let w = (frame.right - frame.left) as f64 / 10.0;
        let layout: [(&str, f64); 3] = [("qwertyuiop", 0.5), ("asdfghjkl", 1.0), ("zxcvbnm", 2.0)];
        let mut out = Vec::with_capacity(26);
        for (r, (letters, indent)) in layout.iter().enumerate() {
            let cy = self.row_y(frame, r as f64);
            let top = self.row_y(frame, r as f64 - 0.5);
            for (i, ch) in letters.chars().enumerate() {
                let cx = (frame.left as f64 + (i as f64 + indent) * w) as i32;
                out.push(UiNode::synthetic_key(ch.to_string(), cx, cy, top));
            }
        }
        out
    }

    /// Extracts single-letter keys (`a`..=`z`) mapped to `(center_x, center_y, top)`.
    pub fn keys(nodes: &[UiNode]) -> HashMap<char, (i32, i32, i32)> {
        let mut map = HashMap::new();
        for n in nodes {
            let label = n.label();
            let mut chars = label.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if ch.is_ascii_alphabetic() {
                    if let Some(b) = n.bounds {
                        map.insert(ch.to_ascii_lowercase(), (b.center_x(), b.center_y(), b.top));
                    }
                }
            }
        }
        map
    }

    /// Dumps all windows via `uiautomator dump --windows`, updates `keyboard_frame`, and
    /// synthesizes QWERTY letter keys when the frame is visible but letter nodes are absent.
    pub fn nodes(&mut self) -> Result<Vec<UiNode>> {
        let xml = self.adb.uiautomator_dump(true, false)?;
        self.last_xml = xml.clone();
        let mut parsed = parse_uiautomator_xml(&xml)?;
        let mut found_frame = None;
        if let Some(frame_node) = find_by_resource_id(&parsed, &self.frame_id) {
            if let Some(b) = frame_node.bounds {
                found_frame = Some(b);
                self.keyboard_frame = Some(b);
            }
        }
        if let Some(frame) = found_frame {
            if Self::keys(&parsed).is_empty() {
                parsed.extend(self.letter_keys(frame));
            }
        }
        Ok(parsed)
    }

    /// Returns `{label: bounds}` for the first node of each label across all windows.
    pub fn node_bounds(&mut self) -> Result<HashMap<String, Bounds>> {
        let ns = self.nodes()?;
        let mut out = HashMap::new();
        for n in ns {
            if let Some(b) = n.bounds {
                out.entry(n.label().to_string()).or_insert(b);
            }
        }
        Ok(out)
    }

    /// Returns all labels visible to TalkBack (`uiautomator dump --compressed --windows`).
    pub fn important_labels(&self) -> Result<std::collections::HashSet<String>> {
        let xml = self.adb.uiautomator_dump(true, true)?;
        let ns = parse_uiautomator_xml(&xml)?;
        Ok(ns.into_iter().map(|n| n.label().to_string()).collect())
    }

    /// Finds the first node matching exact `label` in a fresh dump.
    pub fn node(&mut self, label: &str) -> Result<Option<UiNode>> {
        let ns = self.nodes()?;
        Ok(ns.into_iter().find(|n| n.label() == label))
    }

    /// Maps every labelled node inside `keyboard_frame` to its center `(x, y)` (single letters lowercased).
    pub fn key_spots(&mut self) -> Result<HashMap<String, (i32, i32)>> {
        let ns = self.nodes()?;
        let Some(frame) = self.keyboard_frame else {
            return Ok(HashMap::new());
        };
        let mut spots = HashMap::new();
        for n in ns {
            let label = n.label();
            if label.is_empty() {
                continue;
            }
            if let Some(b) = n.bounds {
                let (cx, cy) = b.center();
                if frame.left <= cx && cx <= frame.right && frame.top <= cy && cy <= frame.bottom {
                    let key = if label.len() == 1 && label.as_bytes()[0].is_ascii_alphabetic() {
                        label.to_ascii_lowercase()
                    } else {
                        label.to_string()
                    };
                    spots.insert(key, (cx, cy));
                }
            }
        }
        Ok(spots)
    }

    /// Globe key position: 3rd column of the bottom row over the last `keyboard_frame`.
    pub fn globe_spot(&self) -> Result<(i32, i32)> {
        let frame = self
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame known for globe_spot"))?;
        let x = frame.left + ((3.0 * (frame.right - frame.left) as f64) / 10.0) as i32;
        let y = self.row_y(frame, 3.0);
        Ok((x, y))
    }

    pub fn tap_globe(&self) -> Result<()> {
        let (x, y) = self.globe_spot()?;
        self.adb.input_tap(x, y)
    }

    /// Holds the globe until its language list appears, slides to `name`, and releases (#526).
    pub fn pick_language(&mut self, name: &str) -> Result<()> {
        let at = self.globe_spot()?;
        self.adb.input_motionevent("DOWN", at.0, at.1, true)?;
        let res = (|| -> Result<(i32, i32)> {
            thread::sleep(Duration::from_secs(1));
            let ns = self.nodes()?;
            ns.iter()
                .find(|n| n.label() == name && n.class == "android.widget.Button")
                .and_then(|n| n.center())
                .ok_or_else(|| Error::fail(format!("no {name} in the globe's list")))
        })();
        let to = match &res {
            Ok(pt) => *pt,
            Err(_) => at,
        };
        let _ = self.adb.input_motionevent("MOVE", to.0, to.1, false);
        let _ = self.adb.input_motionevent("UP", to.0, to.1, false);
        res?;
        thread::sleep(Duration::from_secs(2));
        Ok(())
    }

    /// Vertical band `(top, bottom)` of the suggestion bar directly above `keyboard_frame`.
    pub fn bar_row(&self, nodes: &[UiNode]) -> Option<(i32, i32)> {
        if Self::keys(nodes).is_empty() {
            return None;
        }
        let frame = self.keyboard_frame?;
        Some((frame.top - 130, frame.top))
    }

    /// Candidate texts in the suggestion bar, ordered left to right.
    pub fn candidates(&self, nodes: &[UiNode]) -> Vec<String> {
        let Some((bar_top, bar_bottom)) = self.bar_row(nodes) else {
            return Vec::new();
        };
        let mut bar: Vec<(i32, String)> = Vec::new();
        for n in nodes {
            let label = n.label();
            if label.is_empty() || n.class != "android.widget.TextView" {
                continue;
            }
            if FAILURE_NOTICES.contains(&label) || PREPARING.iter().any(|p| label.starts_with(p)) {
                continue;
            }
            if let Some(b) = n.bounds {
                let cy = b.center_y();
                if bar_top < cy && cy < bar_bottom {
                    bar.push((b.center_x(), label.to_string()));
                }
            }
        }
        bar.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        bar.into_iter().map(|(_, label)| label).collect()
    }

    /// Opens the suggestion bar's expanded grid and returns its candidates in reading order.
    pub fn expanded_candidates(&mut self) -> Result<Vec<String>> {
        let ns = self.nodes()?;
        let (bar_top, bar_bottom) = self
            .bar_row(&ns)
            .ok_or_else(|| Error::fail("no suggestion bar for expanded_candidates"))?;
        let button = ns
            .iter()
            .filter(|n| n.class == "android.widget.Button")
            .filter_map(|n| n.center())
            .filter(|&(_, cy)| bar_top < cy && cy < bar_bottom)
            .max()
            .ok_or_else(|| Error::fail("no expand button in suggestion bar"))?;
        self.adb.input_tap(button.0, button.1)?;
        thread::sleep(Duration::from_millis(1500));

        let ns2 = self.nodes()?;
        let mut grid: Vec<(i32, i32, String)> = Vec::new();
        for n in ns2 {
            let label = n.label();
            if label.is_empty() || n.class != "android.widget.TextView" {
                continue;
            }
            if let Some(b) = n.bounds {
                if b.center_y() > bar_bottom {
                    grid.push((b.top, b.center_x(), label.to_string()));
                }
            }
        }
        grid.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        Ok(grid.into_iter().map(|(_, _, label)| label).collect())
    }

    pub fn field_text(&mut self) -> Result<String> {
        let ns = self.nodes()?;
        Ok(edit_text(&ns))
    }

    /// Waits until the field's text stops changing (skipped in `old_mode`).
    pub fn settle(&mut self, seconds: u64) -> Result<()> {
        if self.old_mode {
            return Ok(());
        }
        let mut last: Option<String> = None;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            let text = self.field_text()?;
            if last.as_deref() == Some(text.as_str()) {
                return Ok(());
            }
            last = Some(text);
            thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    /// Taps each lowercase letter of `text` using QWERTY key coordinates, then settles.
    pub fn type_keys(&mut self, text: &str) -> Result<()> {
        let k = wait_for(
            "the keyboard",
            || {
                let ns = self.nodes()?;
                let map = Self::keys(&ns);
                Ok(if map.is_empty() { None } else { Some(map) })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        for ch in text.chars() {
            let &(x, y, _) = k
                .get(&ch)
                .ok_or_else(|| Error::fail(format!("key {ch:?} not on keyboard")))?;
            self.adb.input_tap(x, y)?;
        }
        thread::sleep(Duration::from_millis(1500));
        self.settle(30)?;
        Ok(())
    }

    /// Taps letters, spaces (`"Space"`), and bottom-row punctuation via `key_spots`.
    pub fn type_text(&mut self, text: &str) -> Result<()> {
        let spots = wait_for(
            "the keyboard",
            || {
                let s = self.key_spots()?;
                Ok(if s.contains_key("q") { Some(s) } else { None })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        for ch in text.chars() {
            let key = if ch == ' ' {
                "Space".to_string()
            } else {
                ch.to_string()
            };
            let &(x, y) = spots
                .get(&key)
                .ok_or_else(|| Error::fail(format!("key {key:?} not in key_spots")))?;
            self.adb.input_tap(x, y)?;
        }
        thread::sleep(Duration::from_millis(1500));
        self.settle(30)?;
        Ok(())
    }

    /// Runs a single `monkey` script tapping `points` `gap_ms` milliseconds apart.
    pub fn monkey_taps(&self, points: &[(i32, i32)], gap_ms: u32) -> Result<()> {
        let mut script = String::from("type= raw events\ncount= 1\nspeed= 1.0\nstart data >>\n");
        for &(x, y) in points {
            script.push_str(&format!("Tap({x},{y})\nUserWait({gap_ms})\n"));
        }
        let local = self.logdir.join("fast-taps.txt");
        fs::write(&local, script)?;
        self.adb
            .push(&local, "/data/local/tmp/sebtype-fast-taps.txt")?;
        self.adb
            .shell(&["monkey", "-f", "/data/local/tmp/sebtype-fast-taps.txt", "1"])?;
        self.adb
            .shell(&["rm", "/data/local/tmp/sebtype-fast-taps.txt"])?;
        Ok(())
    }

    /// Types letters, spaces, and periods `gap_ms` apart via `monkey_taps`, then sleeps 3s.
    pub fn type_fast(&mut self, text: &str, gap_ms: u32) -> Result<()> {
        let k = wait_for(
            "the keyboard",
            || {
                let ns = self.nodes()?;
                let map = Self::keys(&ns);
                Ok(if map.is_empty() { None } else { Some(map) })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        let frame = self
            .keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame for type_fast"))?;
        let ns = self.nodes()?;
        let space = if !self.old_mode {
            ns.iter()
                .find(|n| SPACE_LABELS.contains(&n.label()))
                .and_then(|n| n.center())
        } else {
            None
        }
        .unwrap_or_else(|| {
            (
                frame.left + ((5.5 * (frame.right - frame.left) as f64) / 10.0) as i32,
                self.row_y(frame, 3.0),
            )
        });
        let period = ns
            .iter()
            .find(|n| n.label() == "." && n.bounds.map(|b| b.top >= frame.top).unwrap_or(false))
            .and_then(|n| n.center());

        let mut points = Vec::with_capacity(text.len());
        for ch in text.chars() {
            if ch == ' ' {
                points.push(space);
            } else if ch == '.' {
                let p = period.ok_or_else(|| Error::fail("period key not found on keyboard"))?;
                points.push(p);
            } else {
                let &(x, y, _) = k
                    .get(&ch)
                    .ok_or_else(|| Error::fail(format!("key {ch:?} not on keyboard")))?;
                points.push((x, y));
            }
        }
        self.monkey_taps(&points, gap_ms)?;
        thread::sleep(Duration::from_secs(3));
        Ok(())
    }

    /// Opens a fresh `PerfField` activity with optional `kind`, clipboard `clip`, or `image`.
    pub fn open_field(
        &mut self,
        kind: Option<&str>,
        clip: Option<&str>,
        image: bool,
    ) -> Result<()> {
        self.number_row = matches!(kind, Some("password" | "visible-password" | "email"));
        self.adb.input_keyevent("KEYCODE_BACK", false)?;
        self.adb.input_keyevent("KEYCODE_BACK", false)?;

        let mut extra: Vec<&str> = Vec::new();
        if let Some(k) = kind {
            extra.extend_from_slice(&["--es", "kind", k]);
        }
        if let Some(c) = clip {
            extra.extend_from_slice(&["--es", "clip", c]);
        }
        if image {
            extra.extend_from_slice(&["--ez", "clipimage", "true"]);
        }

        let show = |adb: &Adb| -> Result<()> {
            adb.shell(&["ime", "set", IME])?;
            adb.am_start(FIELD, &extra)?;
            Ok(())
        };

        show(&self.adb)?;
        wait_for(
            "the keyboard",
            || {
                let cur = self
                    .adb
                    .shell(&["settings", "get", "secure", "default_input_method"])?;
                if cur.trim() != IME {
                    show(&self.adb)?;
                    return Ok(None);
                }
                let ns = self.nodes()?;
                let map = Self::keys(&ns);
                Ok(if map.is_empty() { None } else { Some(map) })
            },
            KEYBOARD_WAIT_SECS,
            Duration::from_secs(1),
        )?;
        Ok(())
    }

    /// Opens a field, types `text`, and returns candidates (optionally including expanded grid).
    pub fn candidates_for(
        &mut self,
        text: &str,
        expand: bool,
        kind: Option<&str>,
    ) -> Result<Vec<String>> {
        self.open_field(kind, None, false)?;
        self.type_keys(text)?;
        let mut got = wait_for(
            &format!("candidates for {text}"),
            || {
                let ns = self.nodes()?;
                let c = self.candidates(&ns);
                Ok(if c.is_empty() { None } else { Some(c) })
            },
            10,
            Duration::from_secs(1),
        )?;
        if expand {
            for c in self.expanded_candidates()? {
                if !got.contains(&c) {
                    got.push(c);
                }
            }
        }
        Ok(got)
    }

    pub fn tap_candidate(&mut self, word: &str) -> Result<()> {
        let ns = self.nodes()?;
        for n in ns {
            if n.label() == word {
                if let Some((x, y)) = n.center() {
                    self.adb.input_tap(x, y)?;
                    thread::sleep(Duration::from_millis(1500));
                    return Ok(());
                }
            }
        }
        Err(Error::fail(format!("{word} not in the candidate bar")))
    }

    pub fn tap_label(&mut self, labels: &[&str], timeout_secs: u64) -> Result<()> {
        let pt = wait_for(
            labels[0],
            || {
                let ns = self.nodes()?;
                Ok(find_by_label(&ns, labels).and_then(|n| n.center()))
            },
            timeout_secs,
            Duration::from_secs(1),
        )?;
        self.adb.input_tap(pt.0, pt.1)?;
        thread::sleep(Duration::from_secs(1));
        Ok(())
    }

    pub fn tap_key(&mut self, label: &str) -> Result<()> {
        let spots = self.key_spots()?;
        let &(x, y) = spots
            .get(label)
            .ok_or_else(|| Error::fail(format!("key {label:?} not found")))?;
        self.adb.input_tap(x, y)?;
        thread::sleep(Duration::from_millis(1500));
        self.settle(30)?;
        Ok(())
    }

    pub fn swipe_key(&mut self, label: &str, dx: i32) -> Result<()> {
        let spots = self.key_spots()?;
        let &(x, y) = spots
            .get(label)
            .ok_or_else(|| Error::fail(format!("key {label:?} not found")))?;
        self.adb.input_swipe(x, y, x + dx, y, 600)?;
        thread::sleep(Duration::from_millis(1500));
        Ok(())
    }

    pub fn logcat(&self) -> Result<String> {
        if !self.old_mode {
            self.adb.shell(&["logcat -d -s SebType || true"])
        } else {
            self.adb
                .shell(&["logcat -d | grep -F 'ChineseIME (rime)' || true"])
        }
    }

    pub fn screenshot(&self, name: &str) -> Result<()> {
        self.adb.screencap_pull(&self.logdir.join(name))
    }

    pub fn restart_app(&mut self) -> Result<()> {
        self.adb.shell(&["am", "force-stop", PKG])?;
        self.adb.logcat_clear()?;
        self.open_field(None, None, false)?;
        Ok(())
    }

    pub fn stop_keyboard(&self) -> Result<()> {
        let imes = self.adb.shell(&["ime", "list", "-s"])?;
        let other = imes
            .split_whitespace()
            .find(|i| !i.starts_with(PKG))
            .ok_or_else(|| Error::fail("no other keyboard to switch to"))?;
        self.adb.shell(&["ime", "set", other])?;
        self.adb.shell(&["am", "force-stop", PKG])?;
        Ok(())
    }

    /// Returns `(label, x, y)` of the Japanese `あ`/`ア` mode chip in the suggestion bar.
    pub fn chip(&self, nodes: &[UiNode]) -> Option<(String, i32, i32)> {
        let (bar_top, bar_bottom) = self.bar_row(nodes)?;
        for n in nodes {
            let label = n.label();
            if (label == "あ" || label == "ア") && n.class == "android.widget.Button" {
                if let Some((x, y)) = n.center() {
                    if bar_top < y && y < bar_bottom {
                        return Some((label.to_string(), x, y));
                    }
                }
            }
        }
        None
    }

    pub fn tap_chip(&mut self, expect: &str) -> Result<()> {
        let ns = self.nodes()?;
        let (_, x, y) = self
            .chip(&ns)
            .ok_or_else(|| Error::fail("no Japanese mode chip on screen"))?;
        self.adb.input_tap(x, y)?;
        wait_for(
            &format!("the chip to show {expect}"),
            || {
                let ns2 = self.nodes()?;
                Ok(self.chip(&ns2).filter(|(l, _, _)| l == expect))
            },
            10,
            Duration::from_secs(1),
        )?;
        Ok(())
    }

    pub fn open_menu(&mut self) -> Result<()> {
        self.open_field(None, None, false)?;
        let ns = self.nodes()?;
        if !ns.iter().any(|n| ALL_ACTIONS.contains(&n.label())) {
            self.tap_label(OPEN_BAR, 10)?;
        }
        self.tap_label(ALL_ACTIONS, 10)
    }

    pub fn close_menu(&mut self) -> Result<()> {
        self.tap_label(BACK, 10)
    }

    /// Opens the action bar if needed, then taps one of `labels`.
    pub fn action(&mut self, labels: &[&str]) -> Result<()> {
        let ns = self.nodes()?;
        if !ns
            .iter()
            .any(|n| CLOSE_BAR.contains(&n.label()) || labels.contains(&n.label()))
        {
            self.tap_label(OPEN_BAR, 10)?;
        }
        self.tap_label(labels, 10)
    }

    pub fn in_english(&mut self) -> Result<bool> {
        self.open_field(None, None, false)?;
        self.type_keys("x")?;
        let ns = self.nodes()?;
        let notice = ns
            .iter()
            .any(|n| PREPARING.iter().any(|p| n.label().starts_with(p)));
        let cands = self.candidates(&ns);
        let text = edit_text(&ns);
        Ok(self.chip(&ns).is_none()
            && cands.iter().all(|c| c.is_ascii())
            && !notice
            && text.eq_ignore_ascii_case("x"))
    }

    pub fn to_english(&mut self) -> Result<()> {
        for _ in 0..4 {
            if self.in_english()? {
                return Ok(());
            }
            self.tap_globe()?;
            thread::sleep(Duration::from_secs(2));
        }
        Err(Error::fail("no English after tapping the globe"))
    }

    pub fn to_chinese(&mut self) -> Result<()> {
        for _ in 0..6 {
            self.open_field(None, None, false)?;
            self.type_keys("ni")?;
            let ns = self.nodes()?;
            let has_han = self
                .candidates(&ns)
                .iter()
                .any(|c| c.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)));
            if has_han && self.chip(&ns).is_none() {
                return Ok(());
            }
            if ns
                .iter()
                .any(|n| PREPARING.iter().any(|p| n.label().starts_with(p)))
            {
                thread::sleep(Duration::from_secs(5));
                continue;
            }
            self.pick_language("中文 (拼音)")?;
        }
        Err(Error::fail("no 中 after picking it from the globe's list"))
    }

    pub fn to_japanese(&mut self) -> Result<String> {
        let mut restarts = 0usize;
        let mut found: Option<(String, i32, i32)> = None;
        for _ in 0..6 {
            if self.open_field(None, None, false).is_err() {
                let _ = self.adb.shell(&["am", "force-stop", PKG]);
                restarts += 1;
                continue;
            }
            let ns = self.nodes()?;
            if let Some(c) = self.chip(&ns) {
                found = Some(c);
                break;
            }
            self.pick_language("日本語")?;
            let ns2 = self.nodes()?;
            if let Some(c) = self.chip(&ns2) {
                found = Some(c);
                break;
            }
        }
        let c = found.ok_or_else(|| {
            Error::fail("no あ|ア chip after picking 日本語 from the globe's list")
        })?;
        if c.0 != "あ" {
            return Err(Error::fail(format!("日 opened with the chip on {}", c.0)));
        }
        Ok(format!(
            "日 shows the chip on あ ({restarts} restarts after the keyboard didn't come up)"
        ))
    }

    pub fn screen_width(&self) -> Result<i32> {
        let out = self.adb.shell(&["wm", "size"])?;
        let re = Regex::new(r"(\d+)x(\d+)").unwrap();
        let cap = re
            .captures(&out)
            .ok_or_else(|| Error::fail(format!("could not parse wm size: {out}")))?;
        cap[1]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen width: {e}")))
    }

    pub fn screen_size(&self) -> Result<(i32, i32)> {
        let out = self.adb.shell(&["wm", "size"])?;
        let last = out.lines().last().unwrap_or("");
        let re = Regex::new(r"(\d+)x(\d+)").unwrap();
        let cap = re
            .captures(last)
            .ok_or_else(|| Error::fail(format!("could not parse wm size: {out}")))?;
        let w: i32 = cap[1]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen width: {e}")))?;
        let h: i32 = cap[2]
            .parse()
            .map_err(|e| Error::fail(format!("invalid screen height: {e}")))?;
        Ok((w, h))
    }

    pub fn screen_density(&self) -> Result<f64> {
        let out = self.adb.shell(&["wm", "density"])?;
        let re = Regex::new(r"density: (\d+)").unwrap();
        let cap = re
            .captures_iter(&out)
            .last()
            .ok_or_else(|| Error::fail(format!("could not parse wm density: {out}")))?;
        let dpi: f64 = cap[1]
            .parse()
            .map_err(|e| Error::fail(format!("invalid density: {e}")))?;
        Ok(dpi / 160.0)
    }

    pub fn frame_now(&mut self) -> Result<Bounds> {
        self.nodes()?;
        self.keyboard_frame
            .ok_or_else(|| Error::fail("no keyboard frame on screen"))
    }
}
